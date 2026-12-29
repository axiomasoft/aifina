use super::*;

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
        DocKind::IncomeExpenseLedger,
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
