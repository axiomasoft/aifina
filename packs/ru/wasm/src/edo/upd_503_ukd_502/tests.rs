use super::*;
use aifina_ports::XsdValidator;
use aifina_xml_xsd::Libxml2XsdValidator;
use std::io::Read;

#[test]
fn upd_503_seller_xml_validates_against_bundled_xsd() {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(include_bytes!(
        "../../../../atcp/schemas/primary-titles.zip"
    )))
    .expect("open primary-titles.zip");
    let mut validator = Libxml2XsdValidator::new();
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).expect("zip entry");
        let name = file.name().expect("zip entry name").to_string();
        if let Some(stem) = name.strip_suffix(".xsd") {
            let mut xsd = Vec::new();
            file.read_to_end(&mut xsd).expect("read xsd");
            validator.register_schema(stem, xsd);
        }
    }
    let doc = UpdDocument {
        kind: PrimaryKind::Transfer,
        minor_exponent: 2,
        currency: "RUB".into(),
        doc_signed_on: "2026-12-08".into(),
        total_net_minor: 10_000,
        total_gross_minor: 12_200,
        total_vat_minor: 2_200,
        lines: vec![UpdLine {
            vat_num: 22,
            vat_den: 100,
            net_minor: 10_000,
            gross_minor: 12_200,
            vat_minor: 2_200,
            qty_scaled_11: 100_000_000_000,
            trace_codes: Vec::new(),
        }],
        advance_invoices: vec![AdvanceLink {
            invoice_number: "AV-1".into(),
            invoice_date_iso: "2026-11-30".into(),
        }],
    };
    let title = SellerTitle {
        igk: None,
        file_id: "ON_NSCHFDOPPR_7707083893_7708004723_20261208_001".into(),
        number: "UPD-42".into(),
        time: "12.00.00".into(),
        seller: Party {
            name: "ООО Поставщик".into(),
            inn: "7707083893".into(),
        },
        buyer: Party {
            name: "ООО Покупатель".into(),
            inn: "7708004723".into(),
        },
        signer_surname: "Иванов".into(),
        signer_name: "Иван".into(),
        transfer_only: false,
        agent_transfer: false,
        payment: Some(PaymentRef {
            number: "101".into(),
            date_iso: "2026-12-01".into(),
        }),
    };
    let out = emit_upd_seller(&doc, &title).expect("emit UPD 5.03");
    assert_eq!(
        out.filename,
        "ON_NSCHFDOPPR_7707083893_7708004723_20261208_001.xml"
    );
    let report = validator
        .validate(&out.bytes, SELLER_SCHEMA)
        .expect("XSD validate");
    assert!(
        report.valid,
        "UPD 5.03 XSD violations: {:?}",
        report.violations
    );
}
