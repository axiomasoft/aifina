use super::title_specimens::{exchange_specimens, load_bundled_xsds, primary_doc, seller_title};
use super::{SELLER_SCHEMA, Title, exchange, offline_validator, original, upd, validate};
use aifina_docs::model::PrimaryKind;
use aifina_pack_ru_wasm::edo::upd_503_ukd_502 as wasm_edo;
use aifina_ports::{XsdValidationReport, XsdValidator};
use aifina_tax::domain::pack::Archive;
use aifina_xml_xsd::{
    AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL as BAD_ZIP, Libxml2XsdValidator, ZipGuardPolicy,
    inspect_zip_archive, transcode_cp1251_xml, validate_shadow_uppsala,
};
use ed25519_dalek::{Signature, Signer, SigningKey};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Write as _};
use std::time::Instant;
use zip::{
    CompressionMethod, DateTime,
    write::{SimpleFileOptions, ZipWriter},
};

// Uppsala 0.12.1 counts UTF-8 bytes for these Cyrillic attributes.
fn parity(xml: &[u8], rep: &XsdValidationReport) -> bool {
    if rep.valid && rep.violations.is_empty() {
        return true;
    }
    let (col, attr, len, max) = match rep.schema_id.as_str() {
        SELLER_SCHEMA => (175, r#"Функция="СЧФДОП""#, 12, 6),
        "ON_NSCHFDOPPOK_1_997_02_05_03_01" => (492, r#"Функция="СЧФДОП""#, 12, 6),
        "ON_NKORSCHFDOPPR_1_996_03_05_02_01" => (178, r#"Функция="КСЧФДИС""#, 14, 7),
        "ON_NKORSCHFDOPPOK_1_996_04_05_02_01" => (494, r#"ФункцияПр="КСЧФДИС""#, 14, 7),
        "ON_TRNACLGROT_1_973_01_05_01_01_v1" => (1972, r#"РегНомер="А001АА77""#, 11, 9),
        _ => return false,
    };
    let bytes = transcode_cp1251_xml(xml);
    let text = std::str::from_utf8(&bytes).expect("transcoded XML");
    let has = |column: usize, value: &str| {
        text.get(column - 1..)
            .and_then(|s| s.split_once('>'))
            .is_some_and(|(tag, _)| {
                tag.starts_with('<') && tag.split_ascii_whitespace().any(|a| a == value)
            })
    };
    // ОКЕИТип permits 3 OR 4 digits. Uppsala applies both patterns to 796.
    let first = match rep.violations.as_slice() {
        [v] if rep.schema_id != SELLER_SCHEMA => v,
        [v, unit]
            if rep.schema_id == SELLER_SCHEMA
                && has(1151, r#"ЕдИзмПрослеж="796""#)
                && unit.message == "1:1151: Value '796' does not match pattern '[0-9]{4}'" =>
        {
            v
        }
        _ => return false,
    };
    let expected = format!("1:{col}: Value length {len} exceeds maxLength {max}");
    !rep.valid && has(col, attr) && first.message == expected
}

fn wasm_kind(k: PrimaryKind) -> wasm_edo::PrimaryKind {
    match k {
        PrimaryKind::Transfer => wasm_edo::PrimaryKind::Transfer,
        PrimaryKind::Adjustment => wasm_edo::PrimaryKind::Adjustment,
        PrimaryKind::Transport => wasm_edo::PrimaryKind::Transport,
    }
}

#[test]
fn all_bundled_titles_validate_offline_and_agree_with_uppsala_and_pack_emitter() {
    let xsds = load_bundled_xsds();
    let (host, _schemas) = offline_validator().expect("offline validator");
    let mut strict = 0usize;
    let mut doc = primary_doc(PrimaryKind::Transfer, "2026-03-30");
    let fid = "ON_NSCHFDOPPR_7707083893_7708004723_20260330_00000001";
    let src = upd(&doc, &seller_title(fid), &host).expect("UPD 5.03 offline");
    let declaration = br#"<?xml version="1.0" encoding="windows-1251"?>"#;
    assert!(src.bytes.starts_with(declaration));
    let line = wasm_edo::UpdLine {
        vat_num: 22,
        vat_den: 100,
        net_minor: 10_000_000,
        gross_minor: 12_200_000,
        vat_minor: 2_200_000,
        qty_scaled_11: doc.lines[0].qty_scaled_11.raw(),
        trace_codes: vec![doc.lines[0].traces[0].code.clone()],
    };
    let adv = wasm_edo::AdvanceLink {
        invoice_number: "АСЧФ-07".into(),
        invoice_date_iso: "2026-02-15".into(),
    };
    let mut wdoc = wasm_edo::UpdDocument {
        kind: wasm_edo::PrimaryKind::Transfer,
        minor_exponent: 2,
        currency: "RUB".into(),
        doc_signed_on: "2026-03-30".into(),
        total_net_minor: 10_000_000,
        total_gross_minor: 12_200_000,
        total_vat_minor: 2_200_000,
        lines: vec![line],
        advance_invoices: vec![adv],
    };
    let party = |n: &str, i: &str| wasm_edo::Party {
        name: n.into(),
        inn: i.into(),
    };
    let pay = wasm_edo::PaymentRef {
        number: "ПП-101".into(),
        date_iso: "2026-02-14".into(),
    };
    let wtitle = wasm_edo::SellerTitle {
        igk: None,
        file_id: fid.into(),
        number: "УПД-07".into(),
        time: "12.00.00".into(),
        seller: party("ООО Поставщик", "7707083893"),
        buyer: party("ООО Покупатель", "7708004723"),
        signer_surname: "Иванов".into(),
        signer_name: "Иван".into(),
        transfer_only: false,
        agent_transfer: false,
        payment: Some(pay),
    };
    let wout = wasm_edo::emit_upd_seller(&wdoc, &wtitle).expect("wasm emit_upd_seller");
    assert_eq!(src.filename, wout.filename);
    assert_eq!(src.bytes, wout.bytes);
    let seller_xsd = transcode_cp1251_xml(&xsds[SELLER_SCHEMA]);
    let up_seller = validate_shadow_uppsala(&src.bytes, &seller_xsd, SELLER_SCHEMA).expect("up");
    assert!(parity(&src.bytes, &up_seller), "{up_seller:?}");
    let cp = encoding_rs::WINDOWS_1251;
    let xml = cp.decode(&src.bytes).0.replace("СЧФДОП", "ABCDEFGHIJKL");
    assert!(!parity(&cp.encode(&xml).0, &up_seller));
    let mut bad = up_seller;
    let v = bad.violations[0].clone();
    bad.violations[0].message = "1:50: Value length 12 exceeds maxLength 6".into();
    assert!(!parity(&src.bytes, &bad));
    bad.violations[0] = v.clone();
    bad.violations.push(v);
    assert!(!parity(&src.bytes, &bad));
    let mut other = doc.lines[0].traces[0].clone();
    other.code = "00000001/000002/0000003/0005".into();
    wdoc.lines[0].trace_codes.push(other.code.clone());
    doc.lines[0].traces.push(other);
    assert!(upd(&doc, &seller_title(fid), &host).is_err());
    assert!(wasm_edo::emit_upd_seller(&wdoc, &wtitle).is_err());
    for (title, kind, signed_on, file_id, body, wt) in exchange_specimens() {
        let doc = primary_doc(kind, signed_on);
        let (_, sid) = title.profile();
        let em = exchange(&doc, file_id, title, body, &host).expect(sid);
        assert_eq!(em.filename, format!("{file_id}.xml"));
        let wem =
            wasm_edo::emit_exchange(wasm_kind(kind), signed_on, file_id, wt, body).expect(sid);
        assert_eq!(em.bytes, wem.bytes, "pack parity {sid}");
        let xsd = transcode_cp1251_xml(&xsds[sid]);
        let sh = validate_shadow_uppsala(&em.bytes, &xsd, sid).expect("up");
        assert!(parity(&em.bytes, &sh), "{sh:?}");
        strict += usize::from(sh.valid);
    }
    assert_eq!(strict, 6);
}

#[test]
fn ukd_legacy_buyer_cutoff_window_2027_03_31_inclusive() {
    let last = primary_doc(PrimaryKind::Adjustment, "2027-03-31");
    let after = primary_doc(PrimaryKind::Adjustment, "2027-04-01");
    assert!(Title::UkdLegacyBuyer.matches(&last));
    assert!(!Title::UkdLegacyBuyer.matches(&after));
    assert!(!Title::UkdLegacyBuyer.matches(&primary_doc(PrimaryKind::Transfer, "2027-03-31")));

    let (host, _schemas) = offline_validator().expect("offline");
    let t = Title::UkdLegacyBuyer;
    let id = "ON_NKORSCHFDOPPOK_7708004723_7707083893_20270401_00000001";
    let err = exchange(&after, id, t, "<ИнфПок/>", &host)
        .err()
        .expect("rej");
    assert_eq!(
        (err.code.as_str(), err.status),
        ("aifina.validation.invalid_payload", 422)
    );
    let mut mock = Libxml2XsdValidator::new();
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?><xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="Файл"><xs:complexType><xs:sequence><xs:element name="ИнфПок" type="xs:string"/></xs:sequence><xs:attribute name="ИдФайл" type="xs:string" use="required"/><xs:attribute name="ВерсФорм" fixed="5.01" use="required"/><xs:attribute name="ВерсПрог" type="xs:string" use="required"/></xs:complexType></xs:element></xs:schema>"#;
    mock.register_schema(t.profile().1, xsd.as_bytes().to_vec());
    let id_ok = "ON_NKORSCHFDOPPOK_7708004723_7707083893_20270331_00000001";
    let leg = exchange(&last, id_ok, t, "<ИнфПок>OK</ИнфПок>", &mock).expect("ok");
    let (dec, _, had_err) = encoding_rs::WINDOWS_1251.decode(&leg.bytes);
    assert!(!had_err && dec.contains(r#"ВерсФорм="5.01""#));
}

#[test]
fn negative_retired_formats_xxe_and_disallowed_archive_entries() {
    let (host, _schemas) = offline_validator().expect("offline");
    let doc = primary_doc(PrimaryKind::Transfer, "2026-03-30");
    for id in [
        "DP_TOVTORGPR_7707083893_7708004723_20260330_00000001",
        "DP_REZRUISP_7707083893_7708004723_20260330_00000002",
    ] {
        let t = Title::UpdSeller;
        let xml = "<Файл/>";
        for result in [
            upd(&doc, &seller_title(id), &host),
            exchange(&doc, id, t, xml, &host),
            original(id, xml.as_bytes().to_vec(), t, &host),
        ] {
            let e = result.err().expect("retired format");
            assert_eq!(e.code, "aifina.validation.invalid_payload");
            assert_eq!(e.status, 422);
        }
    }

    let xsd = transcode_cp1251_xml(&load_bundled_xsds()[SELLER_SCHEMA]);
    let payloads: [&[u8]; 3] = [
        br#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><Root>&xxe;</Root>"#,
        b"<?xml version=\"1.0\"?><Root>a\0b</Root>",
        b"\xFF\xFE<\x00R\x00/\x00>\x00",
    ];
    let xxe = "aifina.parser.doctype_forbidden";
    for p in payloads {
        assert_eq!(
            validate(&host, SELLER_SCHEMA, p).expect_err("xxe").code,
            xxe
        );
        assert_eq!(
            validate_shadow_uppsala(p, &xsd, SELLER_SCHEMA)
                .expect_err("up")
                .code,
            xxe
        );
    }

    let mk = |f: fn(&mut ZipWriter<Cursor<Vec<u8>>>)| {
        let mut w = ZipWriter::new(Cursor::new(Vec::new()));
        f(&mut w);
        w.finish().expect("zip").into_inner()
    };
    let trav = mk(|w| {
        w.start_file("../../evil.xml", SimpleFileOptions::default())
            .expect("s");
        w.write_all(b"<e/>").expect("w");
    });
    let sym = mk(|w| {
        w.add_symlink("etc_passwd", "/etc/passwd", SimpleFileOptions::default())
            .expect("s")
    });
    let bomb = mk(|w| {
        let o = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        w.start_file("bomb.xml", o).expect("s");
        for _ in 0..16 {
            w.write_all(&[0u8; 64 * 1024]).expect("w");
        }
    });
    let strict = ZipGuardPolicy {
        max_unpacked_bytes: 256 * 1024,
        max_single_entry_bytes: 256 * 1024,
        max_compression_ratio: 10_000,
        max_entries: 16,
        forbid_macros: true,
    };
    for (b, pol) in [
        (&trav, ZipGuardPolicy::default()),
        (&sym, ZipGuardPolicy::default()),
        (&bomb, strict),
    ] {
        let err = inspect_zip_archive(b, &pol).expect_err("bad zip");
        assert_eq!(err.ffi_status_code(), BAD_ZIP);
    }
}

fn assemble_signed_pack(ver: &str, guest: Vec<u8>, key: &SigningKey, dt: DateTime) -> Archive {
    let rel =
        aifina_testkit::ru_harness::release_candidate::prepare_release(ver, guest).expect("rel");
    let sig = key.sign(&rel.manifest).to_bytes().to_vec();
    let opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(dt)
        .unix_permissions(0o644);
    let mut z = ZipWriter::new(Cursor::new(Vec::new()));
    let mut entries = rel.files;
    entries.extend([
        ("manifest.jcs.json".into(), rel.manifest),
        ("manifest.jcs.sig".into(), sig),
    ]);
    for (name, data) in entries {
        z.start_file(name, opts).expect("entry");
        z.write_all(&data).expect("write");
    }
    let bytes = z.finish().expect("finish").into_inner();
    let u = aifina_tax_host::atcp_archive::read_pack(&bytes).expect("read_pack");
    let arc = Archive {
        bytes,
        manifest: u.manifest,
        signature: u.signature,
        files: u.files,
        module: rel.module,
    };
    arc.parse().expect("parse signed archive");
    let s = Signature::from_slice(&arc.signature).expect("64-byte sig");
    key.verifying_key()
        .verify_strict(&arc.manifest, &s)
        .expect("verify_strict");
    arc
}

#[test]
fn reproducible_signed_pack_release_matches_byte_for_byte() {
    let key = SigningKey::from_bytes(&[0x42u8; 32]);
    let dt = DateTime::from_date_and_time(2026, 3, 30, 12, 0, 0).expect("clock");
    let guest = b"\x00asm\x01\x00\x00\x00reproducible-pack-guest-v1".to_vec();
    let a1 = assemble_signed_pack("2026.99.0", guest.clone(), &key, dt);
    let a2 = assemble_signed_pack("2026.99.0", guest, &key, dt);
    assert_eq!(a1.signature.as_slice(), key.sign(&a1.manifest).to_bytes());
    assert_eq!(a1.signature, a2.signature);
    assert_eq!(a1.manifest, a2.manifest);
    assert_eq!(a1.files, a2.files);
    assert_eq!(a1.module, a2.module);
    assert_eq!(a1.bytes, a2.bytes);
    assert_eq!(Sha256::digest(&a1.bytes), Sha256::digest(&a2.bytes));
}

#[test]
fn fixed_machine_100_sample_xml_validation_latency() {
    let xsds = load_bundled_xsds();
    let xsd = &xsds[SELLER_SCHEMA];
    let sha = hex::encode(Sha256::digest(xsd));
    let mut v = Libxml2XsdValidator::new();
    v.register_schema(SELLER_SCHEMA, xsd.clone());
    let doc = primary_doc(PrimaryKind::Transfer, "2026-03-30");
    let fid = "ON_NSCHFDOPPR_7707083893_7708004723_20260330_00000001";
    let xml = upd(&doc, &seller_title(fid), &v).expect("UPD XML");
    for _ in 0..5 {
        assert!(v.validate(&xml.bytes, SELLER_SCHEMA).expect("warmup").valid);
    }
    let mut samples = Vec::with_capacity(100);
    for _ in 0..100 {
        let t0 = Instant::now();
        let rep = v.validate(&xml.bytes, SELLER_SCHEMA).expect("validate");
        samples.push(t0.elapsed().as_micros());
        assert!(rep.valid);
    }
    samples.sort_unstable();
    let (p50, p95, p99) = (samples[49], samples[94], samples[98]);
    let mode = ["release", "debug"][usize::from(cfg!(debug_assertions))];
    let eng = Libxml2XsdValidator::ENGINE;
    println!(
        "XML_BENCH mode={mode} validator={eng} schema={SELLER_SCHEMA} schema_sha256={sha} percentile=nearest-rank samples=100 p50_us={p50} p95_us={p95} p99_us={p99}"
    );
    assert!(p99 < 8_000, "XML validation p99 {p99} us exceeded 8 ms SLA");
}
