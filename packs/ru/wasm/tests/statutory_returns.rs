//! Literal Windows-1251 declaration vectors for the native and resource entrypoints.
use aifina_pack_ru_wasm::{compile_return_xml, declarations::ReturnCompiler, math::PackErr};
use encoding_rs::WINDOWS_1251;

const PURCHASE: &str = r#"{"invoiceDate":"2026-03-31","invoiceNumber":"А&<\"'>","sectionCode":"NO_NDS.81","vat":{"currency":"RUB","minor":"999999999999999"}}"#;
const SALE: &str = r#"{"invoiceDate":"2026-02-28","invoiceNumber":"Б","sectionCode":"NO_NDS.91","vat":{"currency":"RUB","minor":"-1"}}"#;
const HEADER: &str = r#"<?xml version="1.0" encoding="windows-1251"?><Файл ВерсФорм="5.12"><Документ КНД="1151001" Период="2026-Q1"><НДС>"#;
const TRAILER: &str = "</НДС></Документ></Файл>";
const BUY: &str = r#"<КнигаПокуп КодРазд="NO_NDS.81" ПризнСвед="0"><СчетФактура Номер="А&amp;&lt;&quot;&apos;&gt;" Дата="2026-03-31" НДСКоп="999999999999999"/></КнигаПокуп>"#;
const SELL: &str = r#"<КнигаПрод КодРазд="NO_NDS.91" ПризнСвед="0"><СчетФактура Номер="Б" Дата="2026-02-28" НДСКоп="-1"/></КнигаПрод>"#;
const KEEP_BUY: &str = r#"<КнигаПокуп КодРазд="NO_NDS.81" ПризнСвед="1"></КнигаПокуп>"#;
const KEEP_SELL: &str = r#"<КнигаПрод КодРазд="NO_NDS.91" ПризнСвед="1"></КнигаПрод>"#;
const BASE: &str = r#""baseSnapshotId":"tax_01J00000000000000000000001","#;

fn exact(xml: &[u8], expected: &str) {
    let (bytes, _, errors) = WINDOWS_1251.encode(expected);
    assert!(!errors);
    assert_eq!(xml, &*bytes);
}
fn invalid<T>(result: Result<T, PackErr>, detail: &str) {
    let error = result.err();
    assert_eq!(
        error.as_ref().map(|e| (e.code.as_str(), e.detail.as_str())),
        Some(("aifina.tax.invalid_input", detail))
    );
}
fn compiler(header: &str) -> Result<ReturnCompiler, PackErr> {
    ReturnCompiler::new("1151001", "5.12", "2026-Q1", &[], header)
}
fn compile(input: &str) -> Result<Vec<u8>, PackErr> {
    compile_return_xml("1151001", "5.12", "2026-Q1", &[], input)
}

#[test]
fn primary_replacement_and_carried_books() -> Result<(), PackErr> {
    let expect = [
        ("", 0, 0, BUY, SELL),
        (BASE, 0, 0, BUY, SELL),
        (BASE, 0, 1, BUY, KEEP_SELL),
        (BASE, 1, 0, KEEP_BUY, SELL),
        (BASE, 1, 1, KEEP_BUY, KEEP_SELL),
    ];
    for (base, p, s, buy, sell) in expect {
        let flags = format!(r#"{{"NO_NDS.81":{p},"NO_NDS.91":{s}}}"#);
        let mut stream = compiler(&format!(r#"{{{base}"sectionFlags":{flags}}}"#))?;
        let mut rows = Vec::new();
        let mut bytes = Vec::new();
        for (flag, section, row) in [(p, "NO_NDS.81", PURCHASE), (s, "NO_NDS.91", SALE)] {
            if flag == 0 {
                bytes.extend(stream.push_chunk(section, &format!("[{row}]"))?);
                rows.push(row);
            }
        }
        bytes.extend(stream.finish()?);
        let expected = format!("{HEADER}{buy}{sell}{TRAILER}");
        exact(&bytes, &expected);
        let input = format!(
            r#"{{{base}"rows":[{}],"sectionFlags":{flags}}}"#,
            rows.join(",")
        );
        for _ in 0..2 {
            exact(&compile(&input)?, &expected);
        }
    }
    exact(&compile("{}")?, &format!("{HEADER}{TRAILER}"));
    Ok(())
}

#[test]
fn invalid_sections_do_not_advance_the_cursor() -> Result<(), PackErr> {
    let mut stream = compiler("{}")?;
    let bad = format!("[{SALE},{PURCHASE}]");
    invalid(
        stream.push_chunk("main", &bad),
        "VAT books must be in section order",
    );
    invalid(compile(&bad), "VAT books must be in section order");
    invalid(
        stream.push_chunk("NO_NDS.81", &format!("[{SALE}]")),
        "invoice book disagrees with section",
    );
    invalid(
        stream.push_chunk("NO_NDS.8", "[]"),
        "unknown VAT book section",
    );
    let mut bytes = stream.push_chunk("NO_NDS.81", &format!("[{PURCHASE}]"))?;
    bytes.extend(stream.push_chunk("NO_NDS.91", &format!("[{SALE}]"))?);
    invalid(
        stream.push_chunk("NO_NDS.81", "[]"),
        "VAT books must be in section order",
    );
    bytes.extend(stream.finish()?);
    exact(&bytes, &format!("{HEADER}{BUY}{SELL}{TRAILER}"));
    invalid(
        compiler(r#"{"sectionFlags":{"NO_NDS.81":2}}"#),
        "ПризнСвед must be 0 or 1",
    );
    invalid(
        compiler(r#"{"sectionFlags":{"NO_NDS.81":1}}"#),
        "missing string `baseSnapshotId`",
    );
    invalid(
        compiler(
            r#"{"baseSnapshotId":"doc_01J00000000000000000000001","sectionFlags":{"NO_NDS.81":1}}"#,
        ),
        "unchanged book requires a base tax snapshot",
    );
    let carried = format!(r#"{{{BASE}"rows":[{SALE}],"sectionFlags":{{"NO_NDS.91":1}}}}"#);
    invalid(
        compile(&carried),
        "unchanged book cannot carry replacement invoices",
    );
    Ok(())
}

#[test]
fn invoice_facet_and_encoding_refusals() {
    for (from, to, detail) in [
        ("RUB", "USD", "invoice VAT currency must be RUB"),
        ("-1", "1.5", "invalid integer `1.5`"),
        ("-1", "-01", "noncanonical integer `-01`"),
        (
            "-1",
            "-1000000000000000",
            "monetary integer `-1000000000000000` exceeds GL bounds",
        ),
        (
            "-1",
            "-9223372036854775809",
            "i64 overflow `-9223372036854775809`",
        ),
        (r#""-1""#, "1", "missing string `minor`"),
        ("Б", " ", "invalid XML attribute text"),
        ("Б", "🚫", "declaration contains text outside Windows-1251"),
        ("Б", r#"\u0001"#, "invalid XML attribute text"),
        ("2026-02-28", "2026-02-29", "expected YYYY-MM-DD"),
    ] {
        invalid(compile(&format!("[{}]", SALE.replace(from, to))), detail);
    }
    invalid(compile("[ ]"), "declaration input must be canonical JCS");
    invalid(
        compile_return_xml(
            "1151001",
            "5.12",
            "2026",
            &[("a".into(), 1), ("a".into(), 2)],
            "{}",
        ),
        "duplicate declaration box",
    );
}

#[test]
fn forms_versions_and_signed_half_unit_boundaries() -> Result<(), PackErr> {
    let expect = [
        ("1151001", "5.12", "НДС"),
        ("1152017", "5.08", "УСН"),
        ("1152017", "5.09", "УСН"),
        ("1151006", "5.13", "Прибыль"),
        ("1151006", "5.14", "Прибыль"),
        ("1153008", "5.00", "ТурНалог"),
        ("1153008", "5.99", "ТурНалог"),
    ];
    for (form, version, element) in expect {
        let boxes = [
            ("d".into(), 150),
            ("c".into(), 149),
            ("b".into(), -149),
            ("a".into(), -150),
        ];
        let xml = compile_return_xml(form, version, "2026", &boxes, "{}")?;
        exact(
            &xml,
            &format!(
                r#"<?xml version="1.0" encoding="windows-1251"?><Файл ВерсФорм="{version}"><Документ КНД="{form}" Период="2026"><{element}><Показатель Код="a" СумРуб="-2" ОстКоп="50"/><Показатель Код="b" СумРуб="-1" ОстКоп="-49"/><Показатель Код="c" СумРуб="1" ОстКоп="49"/><Показатель Код="d" СумРуб="2" ОстКоп="-50"/></{element}></Документ></Файл>"#
            ),
        );
    }
    for (form, version) in [
        ("1151001", "5.13"),
        ("1152017", "5.10"),
        ("1151006", "5.12"),
        ("1153008", "5.1"),
        ("1153008", "5.0X"),
        ("1153008", "6.01"),
        ("1153009", "5.12"),
    ] {
        invalid(
            compile_return_xml(form, version, "2026", &[], "{}"),
            "unsupported declaration KND or format version",
        );
    }
    Ok(())
}
