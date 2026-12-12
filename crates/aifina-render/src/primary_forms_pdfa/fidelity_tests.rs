use super::*;
use crate::{BlueEsigStamp, GostSt00012Payload};
use flate2::read::ZlibDecoder;
use lopdf::{Document, Object};
use std::collections::BTreeMap;
use std::io::Read as _;
use std::time::Instant;

const UPD_FILE: &str = "ON_NSCHFDOPPR_7707083893_7708004723_20260330_00000001.xml";
const UKD_FILE: &str = "ON_NKORSCHFDOPPR_7707083893_7708004723_20260405_00000002.xml";
const SIG: &[u8] = b"CADES-BES-DETACHED-SIGNATURE-SPECIMEN-W51B-0001";

fn cp1251(head: &[u8], tail: &[u8]) -> Vec<u8> {
    let mut x = br#"<?xml version="1.0" encoding="windows-1251"?>"#.to_vec();
    x.extend_from_slice(head);
    x.extend_from_slice(&[0x3C, 0xC4, 0xEE, 0xEA, 0xF3, 0xEC, 0xE5, 0xED, 0xF2]); // "<Документ"
    x.extend_from_slice(tail);
    x
}
fn upd_xml() -> Vec<u8> {
    cp1251(
        b"<File Id=\"ON_NSCHFDOPPR_7707083893_7708004723_20260330_00000001\">",
        b" KND=\"1115131\" Advance=\"122000.00\"/></File>",
    )
}
fn ukd_xml() -> Vec<u8> {
    cp1251(
        b"<File Id=\"ON_NKORSCHFDOPPR_7707083893_7708004723_20260405_00000002\">",
        b" KND=\"1115133\" Ver=\"5.02\"/></File>",
    )
}
fn jcs(title: &str, adv: bool) -> Vec<u8> {
    let mut v: serde_json::Value = serde_json::from_str(
        r#"{"document":{"header":{"id":"doc_01J00000000000000000000007","kind":"UPD_503","economic_date":"2026-03-30","doc_signed_on":"2026-03-30","minor_exponent":2,"totals":{"net":{"currency":"RUB","minor":"10000000"},"vat":{"currency":"RUB","minor":"2200000"},"gross":{"currency":"RUB","minor":"12200000"}}},"lines":[{"id":"lin_01J00000000000000000000008","qty_scaled_11":"1000000000000","price_scaled_11":"1000000000000000","vat_rate":{"num":22,"den":100},"rounding":"HALF_UP","totals":{"net":{"currency":"RUB","minor":"10000000"},"vat":{"currency":"RUB","minor":"2200000"},"gross":{"currency":"RUB","minor":"12200000"}},"traces":[{"id":"trc_01J00000000000000000000009","code":"00000001/000002/0000003/0004"}]}],"advance_invoices":[{"id":"lnk_01J00000000000000000000010","advance_invoice_id":"doc_01J00000000000000000000011","invoice_number":"АСЧФ-07","invoice_date":"2026-02-15"}]}}"#,
    ).expect("json");
    v["form_title"] = serde_json::json!(title);
    v["show_advances"] = serde_json::json!(adv);
    aifina_core::canonicalize_jcs_bytes(&v).expect("jcs")
}
fn plain<'a>(id: &'a str, title: &str, adv: bool) -> PrintInput<'a> {
    PrintInput {
        id,
        jcs: jcs(title, adv),
        xml: None,
        signature: None,
        payment: None,
        sbp: None,
    }
}
fn blue() -> StampMode {
    StampMode::BlueEsigStamp(BlueEsigStamp {
        cert_serial_hex: "01D9A8F400001234AB".into(),
        signer_fio: "Иванов Иван Иванович".into(),
        signer_title: "Главный бухгалтер".into(),
        tsp_utc: "2026-03-30T10:15:00Z".into(),
        mchd_003_guid: Some("550e8400-e29b-41d4-a716-446655440000".into()),
    })
}
fn payment() -> GostSt00012Payload {
    GostSt00012Payload {
        name: "ООО Поставщик".into(),
        personal_acc: "40702810900000012345".into(),
        bank_name: "ПАО Сбербанк".into(),
        bic: "044525225".into(),
        corresp_acc: "30101810400000000225".into(),
        sum_minor: Some(12_200_000),
        payee_inn: Some("7707083893".into()),
        kpp: Some("770701001".into()),
        purpose: Some("Оплата по счёту №07 от 30.03.2026, в т.ч. НДС 22% 22000.00".into()),
        cbc: None,
        oktmo: None,
        extra: BTreeMap::new(),
    }
}
fn decode(s: &lopdf::Stream) -> Vec<u8> {
    if s.dict
        .get(b"Filter")
        .ok()
        .is_some_and(|f| matches!(f, Object::Name(n) if n == b"FlateDecode"))
    {
        let mut out = Vec::new();
        if ZlibDecoder::new(s.content.as_slice())
            .read_to_end(&mut out)
            .is_ok()
        {
            return out;
        }
    }
    s.content.clone()
}
type Attachments = BTreeMap<String, (Vec<u8>, Option<String>)>;
fn inspect(pdf: &[u8]) -> (String, Attachments) {
    let doc = Document::load_mem(pdf).expect("lopdf");
    let (mut xmp, mut atts) = (Vec::new(), BTreeMap::new());
    for obj in doc.objects.values() {
        if let Object::Stream(s) = obj
            && s.dict.get(b"Type").ok().and_then(|o| o.as_name().ok()) == Some(b"Metadata")
        {
            xmp.push(String::from_utf8_lossy(&decode(s)).into_owned());
        }
        let dict = match obj {
            Object::Dictionary(d) => Some(d),
            Object::Stream(s) => Some(&s.dict),
            _ => None,
        };
        if let Some(d) = dict
            && let Ok(Object::String(name, _)) = d.get(b"F")
            && let Ok(Object::Dictionary(ef)) = d.get(b"EF")
            && let Ok(Object::Reference(id)) = ef.get(b"F")
            && let Ok(Object::Stream(ef_s)) = doc.get_object(*id)
        {
            let rel = d
                .get(b"AFRelationship")
                .ok()
                .and_then(|o| o.as_name().ok())
                .map(|b| String::from_utf8_lossy(b).into_owned());
            atts.insert(
                String::from_utf8_lossy(name).into_owned(),
                (decode(ef_s), rel),
            );
        }
    }
    (xmp.join("\n"), atts)
}
fn assert_xmp(xmp: &str, part: &str) {
    assert!(xmp.contains("pdfaid:part") && xmp.contains(part));
    assert!(xmp.contains("pdfaid:conformance") && xmp.contains(">U<"));
}
fn pct(s: &[u128], p: usize) -> u128 {
    s[(s.len() * p)
        .div_ceil(100)
        .saturating_sub(1)
        .min(s.len() - 1)]
}

#[test]
fn pdfa_3u_hybrid_forms_preserve_xmp_source_and_independent_blake3() {
    for (form, file, xml, adv) in [
        (Form::Upd, UPD_FILE, upd_xml(), true),
        (Form::Ukd, UKD_FILE, ukd_xml(), false),
    ] {
        let (xh, sh) = (
            blake3::hash(&xml).to_hex().to_string(),
            blake3::hash(SIG).to_hex().to_string(),
        );
        let run = || {
            let mut inp = plain("doc_01J00000000000000000000007", "", adv);
            inp.xml = Some(EmbeddedXmlAttachment {
                filename: file.into(),
                bytes: xml.clone(),
            });
            inp.signature = Some(SIG.to_vec());
            render(form, blue(), inp).expect("PDF/A-3u")
        };
        let (a, b) = (run(), run());
        assert_eq!(a.profile, PdfaProfile::Pdfa3uHybridXml);
        assert_eq!(a.pdf_bytes, b.pdf_bytes);
        assert_eq!(blake3::hash(&a.pdf_bytes).to_hex().as_str(), a.blake3_hex);
        let (xmp, atts) = inspect(&a.pdf_bytes);
        assert_xmp(&xmp, ">3<");
        for (name, h) in [(file, xh), ("source.sig", sh)] {
            let (bytes, rel) = atts.get(name).expect("att");
            assert_eq!(rel.as_deref(), Some("Source"));
            assert_eq!(blake3::hash(bytes).to_hex().as_str(), h);
        }
    }
}

#[test]
fn pdfa_2u_archival_forms_determinism_xmp_and_invoice_qr() {
    let st = StampMode::Facsimile {
        signer_name: "Иванов И.И.".into(),
        signer_title: "Гендиректор".into(),
    };
    let run_inv = || {
        let mut inp = plain("doc_01J00000000000000000000012", "Счёт на оплату", false);
        inp.payment = Some(payment());
        inp.sbp = Some("https://qr.nspk.ru/AD100060000000000000000000000001?type=02&bank=100000000004&sum=12200000&cur=RUB&crc=B0D7".into());
        render(Form::Invoice, st.clone(), inp).expect("Invoice")
    };
    let (i1, i2) = (run_inv(), run_inv());
    assert_eq!(i1.profile, PdfaProfile::Pdfa2uArchival);
    assert_eq!(i1.pdf_bytes, i2.pdf_bytes);
    let (xmp, atts) = inspect(&i1.pdf_bytes);
    assert_xmp(&xmp, ">2<");
    assert!(atts.is_empty());

    for form in [
        Form::Torg12,
        Form::Act,
        Form::Ko1,
        Form::Ko2,
        Form::Ko4,
        Form::Ao1,
        Form::Transport,
    ] {
        let title = format!("{form:?}");
        let run = || {
            render(
                form,
                StampMode::None,
                plain("doc_01J00000000000000000000013", &title, false),
            )
            .expect("pdf")
        };
        let (a, b) = (run(), run());
        assert_eq!(a.profile, PdfaProfile::Pdfa2uArchival);
        assert_eq!(a.pdf_bytes, b.pdf_bytes);
        assert_eq!(blake3::hash(&a.pdf_bytes).to_hex().as_str(), a.blake3_hex);
        assert_xmp(&inspect(&a.pdf_bytes).0, ">2<");
    }
}

#[test]
fn negative_statutory_facsimile_and_attachment_guards() {
    let fac = StampMode::Facsimile {
        signer_name: "Петров П.П.".into(),
        signer_title: "Директор".into(),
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
            fac.clone(),
            plain("doc_01J00000000000000000000014", "", false),
        )
        .expect_err("fac");
        assert!(matches!(
            err,
            RenderError::FacsimileForbiddenOnStatutoryDoc { .. }
        ));
    }
    let mut no_xml = plain("doc_01J00000000000000000000015", "", false);
    no_xml.signature = Some(SIG.to_vec());
    assert!(matches!(
        render(Form::Upd, StampMode::None, no_xml).expect_err("no xml"),
        RenderError::PdfaConformanceFailed(_)
    ));
    let mut empty_sig = plain("doc_01J00000000000000000000016", "", false);
    empty_sig.xml = Some(EmbeddedXmlAttachment {
        filename: UPD_FILE.into(),
        bytes: upd_xml(),
    });
    empty_sig.signature = Some(Vec::new());
    assert!(matches!(
        render(Form::Upd, StampMode::None, empty_sig).expect_err("empty"),
        RenderError::PdfaConformanceFailed(_)
    ));
    let no_pay = render(
        Form::Invoice,
        StampMode::None,
        plain("doc_01J00000000000000000000017", "Счёт", false),
    );
    assert!(matches!(
        no_pay.expect_err("no payment"),
        RenderError::InvalidBarcodeInput(_)
    ));
}

#[test]
fn fixed_machine_100_sample_render_latency() {
    let (xml, raw_jcs, st) = (upd_xml(), jcs("", true), blue());
    let run_one = || {
        let mut inp = PrintInput {
            id: "doc_01J00000000000000000000018",
            jcs: raw_jcs.clone(),
            xml: None,
            signature: Some(SIG.to_vec()),
            payment: None,
            sbp: None,
        };
        inp.xml = Some(EmbeddedXmlAttachment {
            filename: UPD_FILE.into(),
            bytes: xml.clone(),
        });
        render(Form::Upd, st.clone(), inp).expect("timed render")
    };
    for _ in 0..3 {
        let _ = run_one();
    }
    let mut samples = Vec::with_capacity(100);
    for _ in 0..100 {
        let t0 = Instant::now();
        let art = run_one();
        samples.push(t0.elapsed().as_micros());
        assert_eq!(art.profile, PdfaProfile::Pdfa3uHybridXml);
    }
    samples.sort_unstable();
    let (p50, p95, p99) = (pct(&samples, 50), pct(&samples, 95), pct(&samples, 99));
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
