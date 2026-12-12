use super::title_specimens::{exchange_specimens, load_bundled_xsds, primary_doc, seller_title};
use super::{SELLER_SCHEMA, Title, exchange, offline_validator, original, upd, validate};
use aifina_docs::model::PrimaryKind;
use aifina_pack_ru_wasm::edo::upd_503_ukd_502 as wasm_edo;
use aifina_ports::XsdValidator;
use aifina_xml_xsd::{
    AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL, Libxml2XsdValidator, ZipGuardPolicy,
    inspect_zip_archive, transcode_cp1251_xml, validate_shadow_uppsala,
};
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Write as _};
use std::time::Instant;
use zip::CompressionMethod;
use zip::write::{SimpleFileOptions, ZipWriter};

fn nearest_rank_percentile(sorted: &[u128], pct: usize) -> u128 {
    let idx = (sorted.len() * pct).div_ceil(100).saturating_sub(1);
    sorted[idx.min(sorted.len() - 1)]
}

fn wasm_kind(kind: PrimaryKind) -> wasm_edo::PrimaryKind {
    match kind {
        PrimaryKind::Transfer => wasm_edo::PrimaryKind::Transfer,
        PrimaryKind::Adjustment => wasm_edo::PrimaryKind::Adjustment,
        PrimaryKind::Transport => wasm_edo::PrimaryKind::Transport,
    }
}

#[test]
fn all_bundled_titles_validate_offline_and_agree_with_uppsala_and_pack_emitter() {
    let xsds = load_bundled_xsds();
    let (host, _schemas) = offline_validator().expect("sandboxed offline validator");

    // 1. UpdSeller via `upd()` + compare with `packs/ru/wasm::emit_upd_seller` + shadow uppsala.
    let doc = primary_doc(PrimaryKind::Transfer, "2026-03-30");
    let file_id = "ON_NSCHFDOPPR_7707083893_7708004723_20260330_00000001";
    let title = seller_title(file_id);
    let source = upd(&doc, &title, &host).expect("UPD 5.03 seller XML must validate offline");
    assert_eq!(
        source.filename,
        "ON_NSCHFDOPPR_7707083893_7708004723_20260330_00000001.xml"
    );
    assert!(
        source
            .bytes
            .starts_with(br#"<?xml version="1.0" encoding="windows-1251"?>"#),
        "UPD bytes must declare windows-1251"
    );

    let wasm_doc = wasm_edo::UpdDocument {
        kind: wasm_edo::PrimaryKind::Transfer,
        minor_exponent: 2,
        currency: "RUB".to_owned(),
        doc_signed_on: "2026-03-30".to_owned(),
        total_net_minor: 10_000_000,
        total_gross_minor: 12_200_000,
        total_vat_minor: 2_200_000,
        lines: vec![wasm_edo::UpdLine {
            vat_num: 22,
            vat_den: 100,
            net_minor: 10_000_000,
            gross_minor: 12_200_000,
            vat_minor: 2_200_000,
            trace_codes: vec!["00000001/000002/0000003/0004".to_owned()],
        }],
        advance_invoices: vec![wasm_edo::AdvanceLink {
            invoice_number: "АСЧФ-07".to_owned(),
            invoice_date_iso: "2026-02-15".to_owned(),
        }],
    };
    let wasm_title = wasm_edo::SellerTitle {
        igk: None,
        file_id: file_id.to_owned(),
        number: "УПД-07".to_owned(),
        time: "12.00.00".to_owned(),
        seller: wasm_edo::Party {
            name: "ООО Поставщик".to_owned(),
            inn: "7707083893".to_owned(),
        },
        buyer: wasm_edo::Party {
            name: "ООО Покупатель".to_owned(),
            inn: "7708004723".to_owned(),
        },
        signer_surname: "Иванов".to_owned(),
        signer_name: "Иван".to_owned(),
        transfer_only: false,
        agent_transfer: false,
        payment: Some(wasm_edo::PaymentRef {
            number: "ПП-101".to_owned(),
            date_iso: "2026-02-14".to_owned(),
        }),
    };
    let wasm_out = wasm_edo::emit_upd_seller(&wasm_doc, &wasm_title).expect("wasm emit_upd_seller");
    assert_eq!(source.filename, wasm_out.filename);
    assert_eq!(
        source.bytes, wasm_out.bytes,
        "runtime upd() and packs/ru/wasm emit_upd_seller() must match byte-for-byte"
    );

    let seller_xsd_utf8 = transcode_cp1251_xml(xsds.get(SELLER_SCHEMA).expect("seller xsd"));
    let uppsala_seller = validate_shadow_uppsala(&source.bytes, &seller_xsd_utf8, SELLER_SCHEMA)
        .expect("uppsala shadow on UpdSeller");
    assert_uppsala_agrees_with_libxml2(SELLER_SCHEMA, &uppsala_seller);

    // 2. All 10 remaining bundled titles via `exchange()` + `emit_exchange()` + `uppsala` shadow.
    let mut failures = Vec::new();
    for spec in exchange_specimens() {
        let doc = primary_doc(spec.kind, spec.signed_on);
        let (_, schema_id) = spec.title.profile();
        let emitted = match exchange(&doc, spec.file_id, spec.title, spec.body, &host) {
            Ok(e) => e,
            Err(e) => {
                failures.push(format!("{schema_id} libxml2: {}", e.detail));
                continue;
            }
        };
        assert_eq!(emitted.filename, format!("{}.xml", spec.file_id));

        let wasm_emitted = wasm_edo::emit_exchange(
            wasm_kind(spec.kind),
            spec.signed_on,
            spec.file_id,
            spec.wasm_title,
            spec.body,
        )
        .unwrap_or_else(|e| panic!("wasm emit_exchange failed for {schema_id}: {e:?}"));
        assert_eq!(
            emitted.bytes, wasm_emitted.bytes,
            "runtime exchange() and wasm emit_exchange() must match byte-for-byte for {schema_id}"
        );

        let xsd_raw = xsds
            .get(schema_id)
            .unwrap_or_else(|| panic!("missing bundled XSD {schema_id}"));
        let xsd_utf8 = transcode_cp1251_xml(xsd_raw);
        match validate_shadow_uppsala(&emitted.bytes, &xsd_utf8, schema_id) {
            Ok(shadow) => assert_uppsala_agrees_with_libxml2(schema_id, &shadow),
            Err(e) => failures.push(format!("{schema_id} uppsala: {}", e.detail)),
        }
    }
    assert!(
        failures.is_empty(),
        "title corpus failures:\n{}",
        failures.join("\n")
    );
}

/// Checks parity between `libxml2` (authoritative) and `uppsala 0.12.1` shadow.
///
/// Documented P6.1 §3.2 allowlist for `uppsala =0.12.1`:
/// - `uppsala 0.12.1` evaluates `xs:maxLength` / `xs:length` on UTF-8 byte length instead of
///   Unicode character count, causing false positives on valid Cyrillic strings (`СЧФДОП` = 6 chars,
///   12 UTF-8 bytes vs `maxLength=6`). Any other violation fails the test immediately.
fn assert_uppsala_agrees_with_libxml2(schema_id: &str, shadow: &aifina_ports::XsdValidationReport) {
    let unexpected: Vec<_> = shadow
        .violations
        .iter()
        .filter(|v| {
            !v.message.contains("exceeds maxLength") && !v.message.contains("does not equal length")
        })
        .collect();
    assert!(
        unexpected.is_empty(),
        "uppsala shadow disagreed with libxml2 on {schema_id}: {unexpected:?}"
    );
}

#[test]
fn ukd_legacy_buyer_cutoff_window_2027_03_31_inclusive() {
    let last_day = primary_doc(PrimaryKind::Adjustment, "2027-03-31");
    let day_after = primary_doc(PrimaryKind::Adjustment, "2027-04-01");
    let transfer = primary_doc(PrimaryKind::Transfer, "2027-03-31");

    assert!(Title::UkdLegacyBuyer.matches(&last_day));
    assert!(!Title::UkdLegacyBuyer.matches(&day_after));
    assert!(!Title::UkdLegacyBuyer.matches(&transfer));

    let (host, _schemas) = offline_validator().expect("offline validator");
    let err = exchange(
        &day_after,
        "ON_NKORSCHFDOPPOK_7708004723_7707083893_20270401_00000001",
        Title::UkdLegacyBuyer,
        "<ИнфПок/>",
        &host,
    )
    .err()
    .expect("UkdLegacyBuyer on 2027-04-01 must be rejected");
    assert_eq!(err.code, "aifina.validation.invalid_payload");
    assert_eq!(err.status, 422);

    // Note: ON_NKORSCHFDOPPOK_1_996_04_05_01_03.xsd is absent from primary-titles.zip;
    // verify `exchange` emits version 5.01 on 2027-03-31 using an in-memory Libxml2XsdValidator.
    let mut mock_validator = Libxml2XsdValidator::new();
    let legacy_schema = Title::UkdLegacyBuyer.profile().1;
    mock_validator.register_schema(
        legacy_schema,
        r#"<?xml version="1.0" encoding="UTF-8"?><xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="Файл"><xs:complexType><xs:sequence><xs:element name="ИнфПок" type="xs:string"/></xs:sequence><xs:attribute name="ИдФайл" type="xs:string" use="required"/><xs:attribute name="ВерсФорм" fixed="5.01" use="required"/><xs:attribute name="ВерсПрог" type="xs:string" use="required"/></xs:complexType></xs:element></xs:schema>"#.as_bytes().to_vec(),
    );
    let legacy = exchange(
        &last_day,
        "ON_NKORSCHFDOPPOK_7708004723_7707083893_20270331_00000001",
        Title::UkdLegacyBuyer,
        "<ИнфПок>OK</ИнфПок>",
        &mock_validator,
    )
    .expect("UkdLegacyBuyer on 2027-03-31 must succeed");
    let (decoded, _, had_errors) = encoding_rs::WINDOWS_1251.decode(&legacy.bytes);
    assert!(!had_errors, "legacy UKD buyer bytes must be valid CP1251");
    assert!(
        decoded.contains(r#"ВерсФорм="5.01""#),
        "legacy UKD buyer must emit format version 5.01, got: {decoded}"
    );
}

#[test]
fn negative_retired_formats_xxe_and_disallowed_archive_entries() {
    let (host, _schemas) = offline_validator().expect("offline validator");
    let transfer_doc = primary_doc(PrimaryKind::Transfer, "2026-03-30");

    // 1. Retired outgoing 551@ (DP_TOVTORGPR) and 552@ (DP_REZRUISP) rejected in 2026.
    for retired_id in [
        "DP_TOVTORGPR_7707083893_7708004723_20260330_00000001",
        "DP_REZRUISP_7707083893_7708004723_20260330_00000002",
    ] {
        let t = seller_title(retired_id);
        let upd_err = upd(&transfer_doc, &t, &host)
            .err()
            .expect("retired format must fail in upd()");
        assert_eq!(upd_err.code, "aifina.validation.invalid_payload");
        assert_eq!(upd_err.status, 422);

        let ex_err = exchange(
            &transfer_doc,
            retired_id,
            Title::UpdSeller,
            "<Документ/>",
            &host,
        )
        .err()
        .expect("retired format must fail in exchange()");
        assert_eq!(ex_err.code, "aifina.validation.invalid_payload");

        let orig_err = original(
            retired_id,
            "<Файл/>".as_bytes().to_vec(),
            Title::UpdSeller,
            &host,
        )
        .err()
        .expect("retired format must fail in original()");
        assert_eq!(orig_err.code, "aifina.validation.invalid_payload");
    }

    // 2. External entities / DOCTYPE / embedded NUL / UTF-16 BOM rejected pre-FFI.
    let xsds = load_bundled_xsds();
    let seller_xsd_utf8 = transcode_cp1251_xml(xsds.get(SELLER_SCHEMA).expect("seller xsd"));
    let xxe_cases: &[&[u8]] = &[
        r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><Файл>&xxe;</Файл>"#.as_bytes(),
        b"<?xml version=\"1.0\"?><Root>a\0b</Root>",
        b"\xFF\xFE<\x00R\x00/\x00>\x00",
    ];
    for payload in xxe_cases {
        let err = validate(&host, SELLER_SCHEMA, payload)
            .expect_err("XXE/NUL/UTF-16 payload must be rejected by sandboxed validator");
        assert_eq!(err.code, "aifina.parser.doctype_forbidden");

        let shadow_err = validate_shadow_uppsala(payload, &seller_xsd_utf8, SELLER_SCHEMA)
            .expect_err("XXE/NUL/UTF-16 payload must also be rejected by uppsala shadow");
        assert_eq!(shadow_err.code, "aifina.parser.doctype_forbidden");
    }

    // 3. Disallowed archive entries: path traversal, symlink, and zip bomb rejected with status 30.
    let build_zip = |f: fn(&mut ZipWriter<&mut Cursor<Vec<u8>>>)| {
        let mut buf = Cursor::new(Vec::new());
        let mut w = ZipWriter::new(&mut buf);
        f(&mut w);
        w.finish().expect("finish zip");
        buf.into_inner()
    };
    let trav = build_zip(|w| {
        w.start_file("../../evil.xml", SimpleFileOptions::default())
            .expect("start");
        w.write_all(b"<evil/>").expect("write");
    });
    let sym = build_zip(|w| {
        w.add_symlink("etc_passwd", "/etc/passwd", SimpleFileOptions::default())
            .expect("symlink");
    });
    let bomb = build_zip(|w| {
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        w.start_file("bomb.xml", opts).expect("start bomb");
        for _ in 0..16 {
            w.write_all(&[0u8; 64 * 1024]).expect("write bomb");
        }
    });
    let strict_policy = ZipGuardPolicy {
        max_unpacked_bytes: 256 * 1024,
        max_single_entry_bytes: 256 * 1024,
        max_compression_ratio: 10_000,
        max_entries: 16,
        forbid_macros: true,
    };
    for (bytes, policy) in [
        (&trav, ZipGuardPolicy::default()),
        (&sym, ZipGuardPolicy::default()),
        (&bomb, strict_policy),
    ] {
        let err = inspect_zip_archive(bytes, &policy)
            .expect_err("disallowed archive entry must be rejected");
        assert_eq!(
            err.ffi_status_code(),
            AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
        );
    }
}

#[test]
fn reproducible_signed_pack_release_matches_byte_for_byte() {
    use aifina_testkit::ru_harness::release_candidate::prepare_release;

    let guest_bytes = b"\x00asm\x01\x00\x00\x00reproducible-pack-guest-v1".to_vec();
    let first = prepare_release("2026.99.0", guest_bytes.clone()).expect("first prepare_release");
    let second = prepare_release("2026.99.0", guest_bytes).expect("second prepare_release");

    assert_eq!(
        first.manifest, second.manifest,
        "manifest JCS must match byte-for-byte"
    );
    assert_eq!(
        first.files, second.files,
        "pack file inventory must match byte-for-byte"
    );
    assert_eq!(
        first.module, second.module,
        "guest module must match byte-for-byte"
    );

    let key = SigningKey::from_bytes(&[0x42u8; 32]);
    let sig1 = key.sign(&first.manifest).to_bytes();
    let sig2 = key.sign(&second.manifest).to_bytes();
    assert_eq!(
        sig1, sig2,
        "deterministic Ed25519 signature over manifest must match"
    );
    assert_eq!(
        Sha256::digest(&first.manifest),
        Sha256::digest(&second.manifest),
        "SHA-256 of canonical manifest must match"
    );
}

#[test]
fn fixed_machine_100_sample_xml_validation_latency() {
    let xsds = load_bundled_xsds();
    let seller_xsd = xsds.get(SELLER_SCHEMA).expect("bundled seller XSD");
    let schema_sha256 = hex::encode(Sha256::digest(seller_xsd));

    let mut validator = Libxml2XsdValidator::new();
    validator.register_schema(SELLER_SCHEMA, seller_xsd.clone());

    let doc = primary_doc(PrimaryKind::Transfer, "2026-03-30");
    let title = seller_title("ON_NSCHFDOPPR_7707083893_7708004723_20260330_00000001");
    let xml = upd(&doc, &title, &validator).expect("build UPD 5.03 XML");

    for _ in 0..5 {
        let rep = validator
            .validate(&xml.bytes, SELLER_SCHEMA)
            .expect("warmup");
        assert!(rep.valid);
    }

    let mut samples_us = Vec::with_capacity(100);
    for _ in 0..100 {
        let start = Instant::now();
        let rep = validator
            .validate(&xml.bytes, SELLER_SCHEMA)
            .expect("validate");
        samples_us.push(start.elapsed().as_micros());
        assert!(rep.valid);
    }
    samples_us.sort_unstable();
    let p50 = nearest_rank_percentile(&samples_us, 50);
    let p95 = nearest_rank_percentile(&samples_us, 95);
    let p99 = nearest_rank_percentile(&samples_us, 99);
    let mode = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!(
        "XML_BENCH mode={mode} validator=libxml2-2.15.4 schema={SELLER_SCHEMA} schema_sha256={schema_sha256} percentile=nearest-rank samples=100 p50_us={p50} p95_us={p95} p99_us={p99}"
    );
    if cfg!(not(debug_assertions)) {
        assert!(p99 < 8_000, "XML validation p99 {p99} us exceeded 8 ms SLA");
    }
}
