//! End-to-end tests for sandboxed Typst PDF/A-2u & PDF/A-3u, signature guard, and barcodes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::io::Read as _;

use aifina_render::{
    BlueEsigStamp, DocKind, EmbeddedXmlAttachment, GostSt00012Payload, PdfaProfile, RenderError,
    RenderSignaturePolicyGuard, RenderTypstPdfaRequest, StampMode, TypstTemplateBundle,
    compile_pdfa, render_blue_esig_stamp_svg, render_gost_st00012_qr_svg, render_pdf417_cmyk_svg,
    render_pdf417_typst_cmyk, render_sbp_qr_svg,
};
use flate2::read::ZlibDecoder;
use lopdf::{Document, Object};

fn sample_upd_template() -> String {
    r#"
#set page(paper: "a4", flipped: true, margin: (x: 10mm, y: 10mm))
#set text(font: "Liberation Sans", size: 8.5pt, lang: "ru")

#if "xml_attachment_name" in sys.inputs and sys.inputs.xml_attachment_name != none {
  pdf.attach(
    sys.inputs.xml_attachment_name,
    relationship: "alternative",
    mime-type: "application/xml",
    description: "ON_NSCHFDOPPR_5_03 XML (windows-1251)"
  )
}

= УНИВЕРСАЛЬНЫЙ ПЕРЕДАТОЧНЫЙ ДОКУМЕНТ (УПД 5.03)
*Номер:* #sys.inputs.doc_number от #sys.inputs.doc_date \
*Продавец:* #sys.inputs.seller_name (ИНН #sys.inputs.seller_inn) \
*Покупатель:* #sys.inputs.buyer_name (ИНН #sys.inputs.buyer_inn) \
*Строка 5б (авансовый СФ):* № #sys.inputs.line_5b_num от #sys.inputs.line_5b_date

#table(
  columns: (auto, 1fr, auto, auto, auto, auto),
  inset: 4pt,
  [*№*], [*Наименование товара (работы, услуги)*], [*Кол-во*], [*Цена*], [*НДС 22%*], [*Всего с НДС*],
  ..sys.inputs.items.map(row => (
    str(row.idx),
    row.name,
    row.qty,
    row.price,
    row.vat_22,
    row.total,
  )).flatten()
)

#pagebreak()
== Итоги и подписи (Лист 2)
*Итого к оплате:* #sys.inputs.grand_total руб. \
#image("blue_stamp.svg", width: 85mm)
"#
    .to_owned()
}

fn build_upd_inputs_jcs(item_count: usize) -> Vec<u8> {
    let items: Vec<serde_json::Value> = (1..=item_count)
        .map(|i| {
            serde_json::json!({
                "idx": i,
                "name": format!("Товарная позиция №{i} (ставка НДС 22%)"),
                "qty": "10.000",
                "price": "1000.00",
                "vat_22": "2200.00",
                "total": "12200.00"
            })
        })
        .collect();

    let payload = serde_json::json!({
        "doc_number": "УПД-2026/00042",
        "doc_date": "06.12.2026",
        "seller_name": "ООО «Ромашка-Трейд»",
        "seller_inn": "7707083893",
        "buyer_name": "АО «Василёк-Логистик»",
        "buyer_inn": "7810000123",
        "line_5b_num": "АВ-0019",
        "line_5b_date": "01.12.2026",
        "grand_total": "305000.00",
        "xml_attachment_name": "ON_NSCHFDOPPR_5_03.xml",
        "items": items
    });
    aifina_core::canonicalize_jcs_bytes(&payload).expect("JCS serialize")
}

fn sample_win1251_xml() -> Vec<u8> {
    // Raw windows-1251 encoded FNS UPD 5.03 XML bytes (including Cyrillic bytes 0xC0..0xFF).
    let mut xml = Vec::new();
    xml.extend_from_slice(br#"<?xml version="1.0" encoding="windows-1251"?>"#);
    xml.extend_from_slice(
        b"<File IdFile=\"ON_NSCHFDOPPR_2BM-7707083893_20261206_0001\" Ver=\"5.03\">",
    );
    // "Документ" in windows-1251: C4 EE EA F3 EC E5 ED F2
    xml.extend_from_slice(b"<");
    xml.extend_from_slice(&[0xC4, 0xEE, 0xEA, 0xF3, 0xEC, 0xE5, 0xED, 0xF2]);
    xml.extend_from_slice(b" KND=\"1115131\" Line5bNum=\"AB-0019\" Line5bDate=\"01.12.2026\"/>");
    xml.extend_from_slice(b"</File>");
    xml
}

fn extract_embedded_files_and_xmp(pdf_bytes: &[u8]) -> (Vec<String>, BTreeMap<String, Vec<u8>>) {
    let doc = Document::load_mem(pdf_bytes).expect("lopdf should parse generated PDF/A");
    let mut xmp_strings = Vec::new();
    let mut attached = BTreeMap::new();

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
                xmp_strings.push(String::from_utf8_lossy(&raw).into_owned());
            }

            if let Ok(Object::String(name_bytes, _)) = stream.dict.get(b"F")
                && let Ok(Object::Dictionary(ef_dict)) = stream.dict.get(b"EF")
                && let Ok(Object::Reference(ef_id)) = ef_dict.get(b"F")
                && let Ok(Object::Stream(ef_stream)) = doc.get_object(*ef_id)
            {
                let name = String::from_utf8_lossy(name_bytes).into_owned();
                attached.insert(name, decode_pdf_stream(ef_stream));
            }
        } else if let Object::Dictionary(dict) = obj
            && let Ok(Object::String(name_bytes, _)) = dict.get(b"F")
            && let Ok(Object::Dictionary(ef_dict)) = dict.get(b"EF")
            && let Ok(Object::Reference(ef_id)) = ef_dict.get(b"F")
            && let Ok(Object::Stream(ef_stream)) = doc.get_object(*ef_id)
        {
            let name = String::from_utf8_lossy(name_bytes).into_owned();
            attached.insert(name, decode_pdf_stream(ef_stream));
        }
    }

    (xmp_strings, attached)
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

#[test]
fn pdfa_3u_upd_503_deterministic_blake3_speed_and_xml_attachment() {
    let stamp = BlueEsigStamp {
        cert_serial_hex: "01D9A8F400001234AB".to_owned(),
        signer_fio: "Иванов Иван Иванович".to_owned(),
        signer_title: "Главный бухгалтер".to_owned(),
        tsp_utc: "2026-12-06T01:00:00Z".to_owned(),
        mchd_003_guid: Some("550e8400-e29b-41d4-a716-446655440000".to_owned()),
    };
    let stamp_svg = render_blue_esig_stamp_svg(&stamp);
    let mut virtual_files = BTreeMap::new();
    virtual_files.insert("blue_stamp.svg".to_owned(), stamp_svg.into_bytes());

    let raw_xml = sample_win1251_xml();
    let req = RenderTypstPdfaRequest {
        doc_id: "01JFEXAMPLEDOCUMENT0000001".to_owned(),
        revision: 3,
        doc_kind: DocKind::Upd,
        stamp_mode: StampMode::BlueEsigStamp(stamp),
        profile: PdfaProfile::Pdfa3uHybridXml,
        template_bundle: TypstTemplateBundle {
            main_typ: sample_upd_template(),
            virtual_files,
            custom_fonts: None,
        },
        inputs_jcs: build_upd_inputs_jcs(25),
        embedded_xml_win1251: Some(EmbeddedXmlAttachment {
            filename: "ON_NSCHFDOPPR_5_03.xml".to_owned(),
            bytes: raw_xml.clone(),
        }),
    };

    // First render (warms static font book / comemo cache).
    let first = compile_pdfa(&req).expect("first PDF/A-3u compile must succeed");
    // Second render (steady-state latency & byte-for-byte determinism).
    let second = compile_pdfa(&req).expect("second PDF/A-3u compile must succeed");

    assert_eq!(first.page_count, 2);
    assert_eq!(first.blake3_hex, second.blake3_hex);
    assert_eq!(first.pdf_bytes, second.pdf_bytes);
    assert_eq!(
        first.deterministic_ident_hex,
        second.deterministic_ident_hex
    );

    if cfg!(not(debug_assertions)) {
        assert!(
            second.elapsed_micros < 30_000,
            "expected < 30 ms in release mode, got {} us",
            second.elapsed_micros
        );
    }

    let (xmp_list, attached) = extract_embedded_files_and_xmp(&second.pdf_bytes);
    assert!(!xmp_list.is_empty(), "PDF/A-3u must contain XMP Metadata");
    let xmp_joined = xmp_list.join("\n");
    assert!(
        xmp_joined.contains("pdfaid:part") && xmp_joined.contains('3'),
        "XMP must declare pdfaid:part = 3, got:\n{xmp_joined}"
    );
    assert!(
        xmp_joined.contains("pdfaid:conformance") && xmp_joined.contains('U'),
        "XMP must declare pdfaid:conformance = U, got:\n{xmp_joined}"
    );

    let extracted_xml = attached
        .get("ON_NSCHFDOPPR_5_03.xml")
        .expect("ON_NSCHFDOPPR_5_03.xml must be embedded in PDF/A-3u");
    assert_eq!(
        extracted_xml.as_slice(),
        raw_xml.as_slice(),
        "embedded windows-1251 XML must match byte-for-byte"
    );
}

#[test]
fn pdfa_3u_auto_attaches_xml_without_template_pdf_attach_and_requires_xml_and_hashes_virtual_files()
{
    // 1. Pdfa3uHybridXml without embedded_xml_win1251 must fail closed.
    let missing_xml_err = compile_pdfa(&RenderTypstPdfaRequest {
        doc_id: "01JFNOXML00000000000000001".to_owned(),
        revision: 1,
        doc_kind: DocKind::Upd,
        stamp_mode: StampMode::None,
        profile: PdfaProfile::Pdfa3uHybridXml,
        template_bundle: TypstTemplateBundle {
            main_typ: "= УПД без вложения".to_owned(),
            virtual_files: BTreeMap::new(),
            custom_fonts: None,
        },
        inputs_jcs: b"{}".to_vec(),
        embedded_xml_win1251: None,
    })
    .expect_err("PDF/A-3u without embedded_xml_win1251 must fail closed");
    assert!(matches!(
        missing_xml_err,
        RenderError::PdfaConformanceFailed(_)
    ));

    // 2. Template without manual `#pdf.attach(...)` still embeds XML automatically in PDF/A-3u.
    let raw_xml = sample_win1251_xml();
    let fns_name = "ON_NSCHFDOPPR_2BM-7707083893_20261206_0001.xml";
    let mut vf_v1 = BTreeMap::new();
    vf_v1.insert(
        "stamp.svg".to_owned(),
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"/>"#.to_vec(),
    );

    let plain_typ = r#"#set text(font: "Liberation Sans", lang: "ru")
= УПД без ручного pdf.attach
#image("stamp.svg", width: 10mm)"#
        .to_owned();

    let artifact_v1 = compile_pdfa(&RenderTypstPdfaRequest {
        doc_id: "01JFAUTOATTACH000000000001".to_owned(),
        revision: 1,
        doc_kind: DocKind::Upd,
        stamp_mode: StampMode::None,
        profile: PdfaProfile::Pdfa3uHybridXml,
        template_bundle: TypstTemplateBundle {
            main_typ: plain_typ.clone(),
            virtual_files: vf_v1,
            custom_fonts: None,
        },
        inputs_jcs: b"{}".to_vec(),
        embedded_xml_win1251: Some(EmbeddedXmlAttachment {
            filename: fns_name.to_owned(),
            bytes: raw_xml.clone(),
        }),
    })
    .expect("PDF/A-3u must auto-attach embedded_xml_win1251");

    assert_eq!(artifact_v1.page_count, 1);
    let (xmp_list, attached) = extract_embedded_files_and_xmp(&artifact_v1.pdf_bytes);
    assert!(xmp_list.join("\n").contains("pdfaid:part"));
    assert_eq!(
        attached
            .get(fns_name)
            .expect("auto-attached XML must exist in PDF/A-3u")
            .as_slice(),
        raw_xml.as_slice()
    );

    // Verify AFRelationship is Alternative.
    let doc = Document::load_mem(&artifact_v1.pdf_bytes).expect("parse auto-attached PDF");
    let has_alternative_rel = doc.objects.values().any(|obj| match obj {
        Object::Dictionary(d) => d
            .get(b"AFRelationship")
            .ok()
            .and_then(|v| v.as_name().ok())
            .is_some_and(|n| n == b"Alternative"),
        _ => false,
    });
    assert!(
        has_alternative_rel,
        "auto-attached XML must have AFRelationship /Alternative"
    );

    // 3. Updating virtual_files without changing main_typ must change deterministic_ident_hex.
    let mut vf_v2 = BTreeMap::new();
    vf_v2.insert(
        "stamp.svg".to_owned(),
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"/>"#.to_vec(),
    );
    let artifact_v2 = compile_pdfa(&RenderTypstPdfaRequest {
        doc_id: "01JFAUTOATTACH000000000001".to_owned(),
        revision: 1,
        doc_kind: DocKind::Upd,
        stamp_mode: StampMode::None,
        profile: PdfaProfile::Pdfa3uHybridXml,
        template_bundle: TypstTemplateBundle {
            main_typ: plain_typ,
            virtual_files: vf_v2,
            custom_fonts: None,
        },
        inputs_jcs: b"{}".to_vec(),
        embedded_xml_win1251: Some(EmbeddedXmlAttachment {
            filename: fns_name.to_owned(),
            bytes: raw_xml,
        }),
    })
    .expect("updated virtual_files must compile");
    assert_ne!(
        artifact_v1.deterministic_ident_hex, artifact_v2.deterministic_ident_hex,
        "template_hash must include virtual_files"
    );
}

#[test]
fn pdfa_3u_rejects_mismatched_attachment_relationship_or_mime_type() {
    let raw_xml = sample_win1251_xml();
    let fns_name = "ON_NSCHFDOPPR_5_03.xml";

    let compile_with_attach = |attach_expr: &str| {
        let main_typ = format!(
            r#"#set text(font: "Liberation Sans", lang: "ru")
{attach_expr}
= УПД 5.03"#
        );
        compile_pdfa(&RenderTypstPdfaRequest {
            doc_id: "01JFBADATTACH0000000000001".to_owned(),
            revision: 1,
            doc_kind: DocKind::Upd,
            stamp_mode: StampMode::None,
            profile: PdfaProfile::Pdfa3uHybridXml,
            template_bundle: TypstTemplateBundle {
                main_typ,
                virtual_files: BTreeMap::new(),
                custom_fonts: None,
            },
            inputs_jcs: b"{}".to_vec(),
            embedded_xml_win1251: Some(EmbeddedXmlAttachment {
                filename: fns_name.to_owned(),
                bytes: raw_xml.clone(),
            }),
        })
    };

    // 1. Relationship mismatch (and omitted relationship) with valid mime-type: "application/xml"
    for bad_relationship_attach in [
        r#"#pdf.attach("ON_NSCHFDOPPR_5_03.xml", relationship: "supplement", mime-type: "application/xml")"#,
        r#"#pdf.attach("ON_NSCHFDOPPR_5_03.xml", relationship: "data", mime-type: "application/xml")"#,
        r#"#pdf.attach("ON_NSCHFDOPPR_5_03.xml", mime-type: "application/xml")"#,
    ] {
        let err = compile_with_attach(bad_relationship_attach)
            .expect_err("PDF/A-3u must reject non-alternative attachment relationship");
        assert!(
            matches!(err, RenderError::PdfaConformanceFailed(_)),
            "expected PdfaConformanceFailed for `{bad_relationship_attach}`, got {err:?}"
        );
        assert_eq!(err.ffi_status_code(), 21);
    }

    // 2. Mime-type mismatch (and omitted mime-type) with valid relationship: "alternative"
    for bad_mime_attach in [
        r#"#pdf.attach("ON_NSCHFDOPPR_5_03.xml", relationship: "alternative", mime-type: "text/plain")"#,
        r#"#pdf.attach("ON_NSCHFDOPPR_5_03.xml", relationship: "alternative", mime-type: "text/xml")"#,
        r#"#pdf.attach("ON_NSCHFDOPPR_5_03.xml", relationship: "alternative")"#,
    ] {
        let err = compile_with_attach(bad_mime_attach)
            .expect_err("PDF/A-3u must reject non-application/xml attachment mime-type");
        assert!(
            matches!(err, RenderError::PdfaConformanceFailed(_)),
            "expected PdfaConformanceFailed for `{bad_mime_attach}`, got {err:?}"
        );
        assert_eq!(err.ffi_status_code(), 21);
    }
}

#[test]
fn sandbox_blocks_preview_packages_and_path_traversal() {
    let base_req = |main_typ: &str| RenderTypstPdfaRequest {
        doc_id: "01JFSANDBOXTEST00000000001".to_owned(),
        revision: 1,
        doc_kind: DocKind::InvoiceToPay,
        stamp_mode: StampMode::None,
        profile: PdfaProfile::Pdfa2uArchival,
        template_bundle: TypstTemplateBundle {
            main_typ: main_typ.to_owned(),
            virtual_files: BTreeMap::new(),
            custom_fonts: None,
        },
        inputs_jcs: br#"{"title":"sandbox"}"#.to_vec(),
        embedded_xml_win1251: None,
    };

    // 1. Block @preview/* package import
    let preview_err = compile_pdfa(&base_req(r#"#import "@preview/tablex:0.0.8": *"#))
        .expect_err("@preview import must be blocked");
    assert!(
        matches!(preview_err, RenderError::SandboxAccessDenied(_)),
        "expected SandboxAccessDenied, got {preview_err:?}"
    );
    assert_eq!(preview_err.ffi_status_code(), 20);

    // 2. Block relative parent traversal #read("../../etc/passwd")
    let traversal_err = compile_pdfa(&base_req(r#"#read("../../etc/passwd")"#))
        .expect_err("path traversal must be blocked");
    assert!(
        matches!(traversal_err, RenderError::SandboxAccessDenied(_)),
        "expected SandboxAccessDenied, got {traversal_err:?}"
    );
    assert_eq!(traversal_err.ffi_status_code(), 20);

    // 3. Block absolute host path #read("/etc/passwd")
    let abs_err = compile_pdfa(&base_req(r#"#read("/etc/passwd")"#))
        .expect_err("host file read must be blocked");
    assert!(
        matches!(abs_err, RenderError::SandboxAccessDenied(_)),
        "expected SandboxAccessDenied, got {abs_err:?}"
    );
}

#[test]
fn signature_policy_guard_forbids_facsimile_on_statutory_docs_only_allows_invoice() {
    let facsimile = StampMode::Facsimile {
        signer_name: "Петров П.П.".to_owned(),
        signer_title: "Генеральный директор".to_owned(),
    };

    let forbidden_kinds = [
        DocKind::Upd,
        DocKind::Ukd,
        DocKind::InvoiceVat,
        DocKind::Act,
        DocKind::Torg12,
        DocKind::Pko,
        DocKind::Rko,
        DocKind::CashOrder,
        DocKind::Ks2,
        DocKind::Ks3,
        DocKind::Bfo,
        DocKind::Kudir,
        DocKind::Osv,
        DocKind::ReconAct,
    ];

    for kind in forbidden_kinds {
        let err = RenderSignaturePolicyGuard::validate(kind, &facsimile)
            .expect_err("facsimile must be rejected on statutory doc");
        assert!(matches!(
            err,
            RenderError::FacsimileForbiddenOnStatutoryDoc { doc_kind } if doc_kind == kind
        ));
        assert_eq!(err.ffi_status_code(), 21);

        let compile_err = compile_pdfa(&RenderTypstPdfaRequest {
            doc_id: "01JFGUARD00000000000000001".to_owned(),
            revision: 1,
            doc_kind: kind,
            stamp_mode: facsimile.clone(),
            profile: PdfaProfile::Pdfa2uArchival,
            template_bundle: TypstTemplateBundle {
                main_typ: "= Test".to_owned(),
                virtual_files: BTreeMap::new(),
                custom_fonts: None,
            },
            inputs_jcs: b"{}".to_vec(),
            embedded_xml_win1251: None,
        })
        .expect_err("compile_pdfa must also enforce RenderSignaturePolicyGuard");
        assert_eq!(compile_err.ffi_status_code(), 21);
    }

    // InvoiceToPay permits Facsimile and renders deterministic PDF/A-2u.
    RenderSignaturePolicyGuard::validate(DocKind::InvoiceToPay, &facsimile)
        .expect("InvoiceToPay must allow facsimile");

    let invoice_req = RenderTypstPdfaRequest {
        doc_id: "01JFINVOICE000000000000001".to_owned(),
        revision: 1,
        doc_kind: DocKind::InvoiceToPay,
        stamp_mode: facsimile,
        profile: PdfaProfile::Pdfa2uArchival,
        template_bundle: TypstTemplateBundle {
            main_typ: r#"#set text(font: "Liberation Sans", lang: "ru")
= Счёт на оплату № 42
Поставщик: #sys.inputs.name"#
                .to_owned(),
            virtual_files: BTreeMap::new(),
            custom_fonts: None,
        },
        inputs_jcs: r#"{"name":"ООО Ромашка"}"#.as_bytes().to_vec(),
        embedded_xml_win1251: None,
    };
    let artifact = compile_pdfa(&invoice_req).expect("PDF/A-2u invoice with facsimile must render");
    assert_eq!(artifact.profile, PdfaProfile::Pdfa2uArchival);
    let (xmp_list, _) = extract_embedded_files_and_xmp(&artifact.pdf_bytes);
    let xmp_joined = xmp_list.join("\n");
    assert!(xmp_joined.contains("pdfaid:part") && xmp_joined.contains('2'));
    assert!(xmp_joined.contains("pdfaid:conformance") && xmp_joined.contains('U'));
}

#[test]
fn gost_st00012_sbp_and_pdf417_cmyk_edge_cases() {
    for sum_minor in [0_i64, 1_i64, 99_999_999_999_i64] {
        let payload = GostSt00012Payload {
            name: "ООО «Ромашка-Финанс»".to_owned(),
            personal_acc: "40702810900000012345".to_owned(),
            bank_name: "АО «ТБанк»".to_owned(),
            bic: "044525974".to_owned(),
            corresp_acc: "30101810145250000974".to_owned(),
            sum_minor: Some(sum_minor),
            payee_inn: Some("7707083893".to_owned()),
            kpp: Some("770701001".to_owned()),
            purpose: Some("Оплата по счёту № 42 (НДС 22%)".to_owned()),
            cbc: None,
            oktmo: None,
            extra: BTreeMap::new(),
        };

        let (text, svg) = render_gost_st00012_qr_svg(&payload).expect("valid ST00012 QR");
        assert!(text.starts_with("ST00012|"));
        assert!(text.contains(&format!("|Sum={sum_minor}|")));
        assert!(text.contains("Name=ООО «Ромашка-Финанс»"));
        assert!(svg.contains("<svg") && svg.contains("</svg>"));
    }

    // Negative kopecks must fail
    let neg_payload = GostSt00012Payload {
        name: "ООО Тест".to_owned(),
        personal_acc: "40702810900000012345".to_owned(),
        bank_name: "Банк".to_owned(),
        bic: "044525974".to_owned(),
        corresp_acc: "30101810145250000974".to_owned(),
        sum_minor: Some(-1),
        payee_inn: None,
        kpp: None,
        purpose: None,
        cbc: None,
        oktmo: None,
        extra: BTreeMap::new(),
    };
    assert!(render_gost_st00012_qr_svg(&neg_payload).is_err());

    // Extra keys must reject '=' and reserved standard ST00012 keys
    let mut eq_extra = BTreeMap::new();
    eq_extra.insert("Foo=Bar".to_owned(), "123".to_owned());
    let eq_payload = GostSt00012Payload {
        extra: eq_extra,
        sum_minor: Some(100),
        ..neg_payload.clone()
    };
    assert!(render_gost_st00012_qr_svg(&eq_payload).is_err());

    for reserved in ["Sum", "sum", "PersonalAcc", "PayeeINN"] {
        let mut res_extra = BTreeMap::new();
        res_extra.insert(reserved.to_owned(), "999".to_owned());
        let res_payload = GostSt00012Payload {
            extra: res_extra,
            sum_minor: Some(100),
            ..neg_payload.clone()
        };
        assert!(
            render_gost_st00012_qr_svg(&res_payload).is_err(),
            "extra key '{reserved}' must be rejected"
        );
    }

    // SBP NSPK CRC16 validation
    let base_url = "https://qr.nspk.ru/AD100004BAL7227F901234567890ABCD?type=02&bank=100000000004&sum=10050&cur=RUB";
    let crc = aifina_render::barcodes::crc16_ccitt_false(base_url.as_bytes());
    let valid_sbp = format!("{base_url}&crc={crc:04X}");
    let sbp_svg = render_sbp_qr_svg(&valid_sbp).expect("valid SBP CRC must pass");
    assert!(sbp_svg.contains("<svg"));

    let bad_sbp = format!("{base_url}&crc={:04X}", crc ^ 0x0001);
    assert!(render_sbp_qr_svg(&bad_sbp).is_err());

    // PDF417 pure CMYK black channel in SVG and Typst PDF/A-2u BFO render
    let pdf417_svg = render_pdf417_cmyk_svg("BFO|5.11|INN=7707083893|YEAR=2026|PAGE=00001")
        .expect("PDF417 SVG must encode");
    assert!(pdf417_svg.contains("cmyk(0%, 0%, 0%, 100%)"));

    let pdf417_typst = render_pdf417_typst_cmyk("BFO|5.11|INN=7707083893|YEAR=2026")
        .expect("PDF417 Typst black-channel markup must encode");
    assert!(pdf417_typst.contains("luma(0%)"));

    let bfo_main = format!(
        r#"#set text(font: "Liberation Sans", lang: "ru")
= БФО ФСБУ 4/2023
{pdf417_typst}"#
    );
    let bfo_artifact = compile_pdfa(&RenderTypstPdfaRequest {
        doc_id: "01JFBFO2026000000000000001".to_owned(),
        revision: 1,
        doc_kind: DocKind::Bfo,
        stamp_mode: StampMode::None,
        profile: PdfaProfile::Pdfa2uArchival,
        template_bundle: TypstTemplateBundle {
            main_typ: bfo_main,
            virtual_files: BTreeMap::new(),
            custom_fonts: None,
        },
        inputs_jcs: b"{}".to_vec(),
        embedded_xml_win1251: None,
    })
    .expect("BFO PDF/A-2u with CMYK PDF417 must compile");
    assert_eq!(bfo_artifact.page_count, 1);
}
