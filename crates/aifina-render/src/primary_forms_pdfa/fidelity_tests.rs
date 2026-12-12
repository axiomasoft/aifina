use super::*;
use crate::{BlueEsigStamp, GostSt00012Payload};
use flate2::read::ZlibDecoder;
use lopdf::{Document, Object};
use std::collections::BTreeMap;
use std::io::Read as _;
use std::time::Instant;

const EXPECTED_UPD_FILENAME: &str = "ON_NSCHFDOPPR_7707083893_7708004723_20260330_00000001.xml";
const EXPECTED_UKD_FILENAME: &str = "ON_NKORSCHFDOPPR_7707083893_7708004723_20260405_00000002.xml";
const EXPECTED_DETACHED_SIG: &[u8] = b"CADES-BES-DETACHED-SIGNATURE-SPECIMEN-W51B-0001";

fn sample_upd_cp1251_bytes() -> Vec<u8> {
    let mut xml = br#"<?xml version="1.0" encoding="windows-1251"?>"#.to_vec();
    xml.extend_from_slice(b"<File Id=\"ON_NSCHFDOPPR_7707083893_7708004723_20260330_00000001\">");
    // "Документ" in Windows-1251: C4 EE EA F3 EC E5 ED F2
    xml.extend_from_slice(b"<");
    xml.extend_from_slice(&[0xC4, 0xEE, 0xEA, 0xF3, 0xEC, 0xE5, 0xED, 0xF2]);
    xml.extend_from_slice(b" KND=\"1115131\" Advance=\"122000.00\"/></File>");
    xml
}

fn sample_ukd_cp1251_bytes() -> Vec<u8> {
    let mut xml = br#"<?xml version="1.0" encoding="windows-1251"?>"#.to_vec();
    xml.extend_from_slice(
        b"<File Id=\"ON_NKORSCHFDOPPR_7707083893_7708004723_20260405_00000002\">",
    );
    xml.extend_from_slice(&[0x3C, 0xC4, 0xEE, 0xEA, 0xF3, 0xEC, 0xE5, 0xED, 0xF2]);
    xml.extend_from_slice(b" KND=\"1115133\" Ver=\"5.02\"/></File>");
    xml
}

fn sample_primary_jcs(form_title: &str, show_advances: bool) -> Vec<u8> {
    let raw = r#"{"document":{"header":{"id":"doc_01J00000000000000000000007","kind":"UPD_503","economic_date":"2026-03-30","doc_signed_on":"2026-03-30","minor_exponent":2,"totals":{"net":{"currency":"RUB","minor":"10000000"},"vat":{"currency":"RUB","minor":"2200000"},"gross":{"currency":"RUB","minor":"12200000"}}},"lines":[{"id":"lin_01J00000000000000000000008","qty_scaled_11":"1000000000000","price_scaled_11":"1000000000000000","vat_rate":{"num":22,"den":100},"rounding":"HALF_UP","totals":{"net":{"currency":"RUB","minor":"10000000"},"vat":{"currency":"RUB","minor":"2200000"},"gross":{"currency":"RUB","minor":"12200000"}},"traces":[{"id":"trc_01J00000000000000000000009","code":"00000001/000002/0000003/0004"}]}],"advance_invoices":[{"id":"lnk_01J00000000000000000000010","advance_invoice_id":"doc_01J00000000000000000000011","invoice_number":"АСЧФ-07","invoice_date":"2026-02-15"}]}}"#;
    let mut payload: serde_json::Value = serde_json::from_str(raw).expect("sample json");
    payload["form_title"] = serde_json::json!(form_title);
    payload["show_advances"] = serde_json::json!(show_advances);
    aifina_core::canonicalize_jcs_bytes(&payload).expect("canonical JCS")
}

fn plain_input<'a>(id: &'a str, title: &str, show_advances: bool) -> PrintInput<'a> {
    PrintInput {
        id,
        jcs: sample_primary_jcs(title, show_advances),
        xml: None,
        signature: None,
        payment: None,
        sbp: None,
    }
}

fn sample_blue_stamp() -> StampMode {
    StampMode::BlueEsigStamp(BlueEsigStamp {
        cert_serial_hex: "01D9A8F400001234AB".to_owned(),
        signer_fio: "Иванов Иван Иванович".to_owned(),
        signer_title: "Главный бухгалтер".to_owned(),
        tsp_utc: "2026-03-30T10:15:00Z".to_owned(),
        mchd_003_guid: Some("550e8400-e29b-41d4-a716-446655440000".to_owned()),
    })
}

fn sample_payment() -> GostSt00012Payload {
    GostSt00012Payload {
        name: "ООО Поставщик".to_owned(),
        personal_acc: "40702810900000012345".to_owned(),
        bank_name: "ПАО Сбербанк".to_owned(),
        bic: "044525225".to_owned(),
        corresp_acc: "30101810400000000225".to_owned(),
        sum_minor: Some(12_200_000),
        payee_inn: Some("7707083893".to_owned()),
        kpp: Some("770701001".to_owned()),
        purpose: Some("Оплата по счёту №07 от 30.03.2026, в т.ч. НДС 22% 22000.00".to_owned()),
        cbc: None,
        oktmo: None,
        extra: BTreeMap::new(),
    }
}

fn decode_pdf_stream(stream: &lopdf::Stream) -> Vec<u8> {
    let is_flate = stream
        .dict
        .get(b"Filter")
        .ok()
        .is_some_and(|f| matches!(f, Object::Name(n) if n == b"FlateDecode"));
    if is_flate {
        let mut decoder = ZlibDecoder::new(stream.content.as_slice());
        let mut out = Vec::new();
        if decoder.read_to_end(&mut out).is_ok() {
            return out;
        }
    }
    stream.content.clone()
}

struct PdfaInspection {
    xmp: String,
    attachments: BTreeMap<String, (Vec<u8>, Option<String>)>,
}

fn inspect_pdfa(pdf_bytes: &[u8]) -> PdfaInspection {
    let doc = Document::load_mem(pdf_bytes).expect("lopdf parse generated PDF/A");
    let mut xmp_parts = Vec::new();
    let mut attachments = BTreeMap::new();

    for obj in doc.objects.values() {
        if let Object::Stream(stream) = obj {
            let is_metadata = stream
                .dict
                .get(b"Type")
                .ok()
                .and_then(|o| o.as_name().ok())
                .is_some_and(|n| n == b"Metadata");
            if is_metadata {
                let raw = decode_pdf_stream(stream);
                xmp_parts.push(String::from_utf8_lossy(&raw).into_owned());
            }
        }
        let dict_opt = match obj {
            Object::Dictionary(d) => Some(d),
            Object::Stream(s) => Some(&s.dict),
            _ => None,
        };
        if let Some(dict) = dict_opt
            && let Ok(Object::String(name_bytes, _)) = dict.get(b"F")
            && let Ok(Object::Dictionary(ef_dict)) = dict.get(b"EF")
            && let Ok(Object::Reference(ef_id)) = ef_dict.get(b"F")
            && let Ok(Object::Stream(ef_stream)) = doc.get_object(*ef_id)
        {
            let name = String::from_utf8_lossy(name_bytes).into_owned();
            let rel = dict
                .get(b"AFRelationship")
                .ok()
                .and_then(|o| o.as_name().ok())
                .map(|b| String::from_utf8_lossy(b).into_owned());
            attachments.insert(name, (decode_pdf_stream(ef_stream), rel));
        }
    }

    PdfaInspection {
        xmp: xmp_parts.join("\n"),
        attachments,
    }
}

fn nearest_rank_percentile(sorted: &[u128], pct: usize) -> u128 {
    let idx = (sorted.len() * pct).div_ceil(100).saturating_sub(1);
    sorted[idx.min(sorted.len() - 1)]
}

#[test]
fn pdfa_3u_hybrid_forms_preserve_xmp_source_and_independent_blake3() {
    let cases = [
        (
            Form::Upd,
            EXPECTED_UPD_FILENAME,
            sample_upd_cp1251_bytes(),
            true,
        ),
        (
            Form::Ukd,
            EXPECTED_UKD_FILENAME,
            sample_ukd_cp1251_bytes(),
            false,
        ),
    ];

    for (form, filename, expected_xml, show_advances) in cases {
        let expected_xml_hash = blake3::hash(&expected_xml).to_hex().to_string();
        let expected_sig_hash = blake3::hash(EXPECTED_DETACHED_SIG).to_hex().to_string();

        let render_once = || {
            render(
                form,
                sample_blue_stamp(),
                PrintInput {
                    id: "doc_01J00000000000000000000007",
                    jcs: sample_primary_jcs("", show_advances),
                    xml: Some(EmbeddedXmlAttachment {
                        filename: filename.to_owned(),
                        bytes: expected_xml.clone(),
                    }),
                    signature: Some(EXPECTED_DETACHED_SIG.to_vec()),
                    payment: None,
                    sbp: None,
                },
            )
            .expect("hybrid PDF/A-3u render must succeed")
        };

        let first = render_once();
        let second = render_once();
        assert_eq!(first.profile, PdfaProfile::Pdfa3uHybridXml);
        assert_eq!(
            first.pdf_bytes, second.pdf_bytes,
            "{form:?} must be byte-deterministic"
        );
        assert_eq!(first.blake3_hex, second.blake3_hex);
        assert_eq!(
            blake3::hash(&first.pdf_bytes).to_hex().as_str(),
            first.blake3_hex,
            "independent BLAKE3 must match reported artifact digest"
        );

        let inspected = inspect_pdfa(&first.pdf_bytes);
        assert!(
            inspected.xmp.contains("pdfaid:part") && inspected.xmp.contains(">3<"),
            "{form:?} XMP missing pdfaid:part=3:\n{}",
            inspected.xmp
        );
        assert!(
            inspected.xmp.contains("pdfaid:conformance") && inspected.xmp.contains(">U<"),
            "{form:?} XMP missing pdfaid:conformance=U:\n{}",
            inspected.xmp
        );

        let (extracted_xml, xml_rel) = inspected
            .attachments
            .get(filename)
            .expect("embedded CP1251 XML must be present");
        assert_eq!(
            xml_rel.as_deref(),
            Some("Source"),
            "{form:?} XML AFRelationship must be Source"
        );
        assert_eq!(
            blake3::hash(extracted_xml).to_hex().as_str(),
            expected_xml_hash,
            "{form:?} extracted XML BLAKE3 must match original CP1251 bytes"
        );

        let (extracted_sig, sig_rel) = inspected
            .attachments
            .get("source.sig")
            .expect("detached source.sig must be present");
        assert_eq!(
            sig_rel.as_deref(),
            Some("Source"),
            "{form:?} .sig AFRelationship must be Source"
        );
        assert_eq!(
            blake3::hash(extracted_sig).to_hex().as_str(),
            expected_sig_hash,
            "{form:?} extracted .sig BLAKE3 must match original signature bytes"
        );
    }
}

#[test]
fn pdfa_2u_archival_forms_determinism_xmp_and_invoice_qr() {
    let invoice_stamp = StampMode::Facsimile {
        signer_name: "Иванов И.И.".to_owned(),
        signer_title: "Генеральный директор".to_owned(),
    };
    let render_invoice = || {
        render(
            Form::Invoice,
            invoice_stamp.clone(),
            PrintInput {
                id: "doc_01J00000000000000000000012",
                jcs: sample_primary_jcs("Счёт на оплату", false),
                xml: None,
                signature: None,
                payment: Some(sample_payment()),
                sbp: Some("https://qr.nspk.ru/AD100060000000000000000000000001?type=02&bank=100000000004&sum=12200000&cur=RUB&crc=B0D7".to_owned()),
            },
        )
        .expect("Invoice PDF/A-2u render with GOST + SBP QR must succeed")
    };
    let inv1 = render_invoice();
    let inv2 = render_invoice();
    assert_eq!(inv1.profile, PdfaProfile::Pdfa2uArchival);
    assert_eq!(inv1.pdf_bytes, inv2.pdf_bytes);
    let inv_inspected = inspect_pdfa(&inv1.pdf_bytes);
    assert!(inv_inspected.xmp.contains("pdfaid:part") && inv_inspected.xmp.contains(">2<"));
    assert!(inv_inspected.xmp.contains("pdfaid:conformance") && inv_inspected.xmp.contains(">U<"));
    assert!(inv_inspected.attachments.is_empty());

    let paper_forms = [
        (Form::Torg12, "ТОРГ-12"),
        (Form::Act, "Акт"),
        (Form::Ko1, "Приходный кассовый ордер (КО-1)"),
        (Form::Ko2, "Расходный кассовый ордер (КО-2)"),
        (Form::Ko4, "Кассовая книга (КО-4)"),
        (Form::Ao1, "Авансовый отчёт (АО-1)"),
        (Form::Transport, "Электронная транспортная накладная"),
    ];
    for (form, title) in paper_forms {
        let out = render(
            form,
            StampMode::None,
            plain_input("doc_01J00000000000000000000013", title, false),
        )
        .expect("archival PDF/A-2u form must render");
        assert_eq!(out.profile, PdfaProfile::Pdfa2uArchival);
        let inspected = inspect_pdfa(&out.pdf_bytes);
        assert!(inspected.xmp.contains("pdfaid:part") && inspected.xmp.contains(">2<"));
        assert!(inspected.xmp.contains("pdfaid:conformance") && inspected.xmp.contains(">U<"));
    }
}

#[test]
fn negative_statutory_facsimile_and_attachment_guards() {
    let facsimile = StampMode::Facsimile {
        signer_name: "Петров П.П.".to_owned(),
        signer_title: "Директор".to_owned(),
    };
    for form in [
        Form::Upd,
        Form::Ukd,
        Form::Torg12,
        Form::Act,
        Form::Ko1,
        Form::Ko2,
        Form::Ko4,
        Form::Ao1,
        Form::Transport,
    ] {
        let err = render(
            form,
            facsimile.clone(),
            plain_input("doc_01J00000000000000000000014", "", false),
        )
        .expect_err("facsimile must be rejected on statutory form");
        assert!(
            matches!(err, RenderError::FacsimileForbiddenOnStatutoryDoc { .. }),
            "unexpected {err:?} for {form:?}"
        );
    }

    let mut no_xml = plain_input("doc_01J00000000000000000000015", "", false);
    no_xml.signature = Some(EXPECTED_DETACHED_SIG.to_vec());
    assert!(matches!(
        render(Form::Upd, StampMode::None, no_xml).expect_err("sig without xml"),
        RenderError::PdfaConformanceFailed(_)
    ));

    let mut empty_sig = plain_input("doc_01J00000000000000000000016", "", false);
    empty_sig.xml = Some(EmbeddedXmlAttachment {
        filename: EXPECTED_UPD_FILENAME.to_owned(),
        bytes: sample_upd_cp1251_bytes(),
    });
    empty_sig.signature = Some(Vec::new());
    assert!(matches!(
        render(Form::Upd, StampMode::None, empty_sig).expect_err("empty sig"),
        RenderError::PdfaConformanceFailed(_)
    ));

    assert!(matches!(
        render(
            Form::Invoice,
            StampMode::None,
            plain_input("doc_01J00000000000000000000017", "Счёт", false)
        )
        .expect_err("missing payment"),
        RenderError::InvalidBarcodeInput(_)
    ));
}

#[test]
fn fixed_machine_100_sample_render_latency() {
    let xml = sample_upd_cp1251_bytes();
    let jcs = sample_primary_jcs("", true);
    let stamp = sample_blue_stamp();

    let run_one = || {
        render(
            Form::Upd,
            stamp.clone(),
            PrintInput {
                id: "doc_01J00000000000000000000018",
                jcs: jcs.clone(),
                xml: Some(EmbeddedXmlAttachment {
                    filename: EXPECTED_UPD_FILENAME.to_owned(),
                    bytes: xml.clone(),
                }),
                signature: Some(EXPECTED_DETACHED_SIG.to_vec()),
                payment: None,
                sbp: None,
            },
        )
        .expect("timed render must succeed")
    };

    for _ in 0..3 {
        let _ = run_one();
    }

    let mut samples_us = Vec::with_capacity(100);
    for _ in 0..100 {
        let start = Instant::now();
        let artifact = run_one();
        samples_us.push(start.elapsed().as_micros());
        assert_eq!(artifact.profile, PdfaProfile::Pdfa3uHybridXml);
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
        "RENDER_BENCH mode={mode} renderer=Typst-0.15.1 fonts=Liberation-Sans-embedded-ignore-system-fonts percentile=nearest-rank samples=100 p50_us={p50} p95_us={p95} p99_us={p99}"
    );
    if cfg!(not(debug_assertions)) {
        assert!(p99 < 30_000, "render p99 {p99} us exceeded 30 ms SLA");
    }
}
