//! Statement fragments, local dates and catalog precision.
#![forbid(unsafe_code)]
use aifina_core::{BusinessDate, CurrencyCode, DateRange};
use aifina_xml_xsd::{
    XmlXsdError,
    iso20022_camt_pain::{parse_camt, parse_camt_with_balances},
};

fn fragment(account: &str, code: &str, amount: &str, direction: &str, date: &str) -> String {
    format!(
        r#"<Stmt><Acct><Id><Othr><Id>{account}</Id></Othr></Id></Acct><Bal><Tp><CdOrPrtry><Cd>{code}</Cd></CdOrPrtry></Tp><Amt Ccy="KWD">{amount}</Amt><CdtDbtInd>{direction}</CdtDbtInd><Dt>{date}</Dt></Bal></Stmt>"#
    )
}
fn document(content: &str) -> String {
    format!(
        r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.08"><BkToCstmrStmt>{content}</BkToCstmrStmt></Document>"#
    )
}
#[test]
fn booked_fragments_use_signed_catalog_units_and_stated_day()
-> Result<(), Box<dyn std::error::Error>> {
    let day = BusinessDate::parse("2026-04-14")?;
    let period = DateRange::new(day, day)?;
    let open = fragment(
        "001",
        "OPBD",
        "1.234",
        "DBIT",
        "<DtTm>2026-04-14T00:01:00+05:00</DtTm>",
    );
    let close = fragment("001", "CLBD", "0.001", "CRDT", "<Dt>2026-04-14</Dt>");
    let other = fragment("001", "ITBD", "9.9999", "CRDT", "<Dt>2026-04-13</Dt>");
    let xml = document(&format!("{close}{other}{open}"));
    let parsed = parse_camt_with_balances(xml.as_bytes(), period, |_| Some(3))?;
    assert_eq!(parsed.len(), 1);
    let [a, b] = parsed[0].daily_balances[&day];
    assert_eq!(
        (a.minor, b.minor, a.currency.as_str(), b.currency.as_str()),
        (-1234, 1, "KWD", "KWD")
    );
    let projection = parse_camt(xml.as_bytes(), period, |_| Some(3))?;
    assert_eq!(projection[0].account20, "001");
    assert!(projection[0].entries.is_empty());
    for bad in [
        open.to_string(),
        format!("{open}{close}{close}"),
        format!("{open}{open}{close}"),
        format!("{open}{}", close.replace("001</Id>", "002</Id>")),
        format!("{open}{}", close.replace("KWD", "EUR")),
        format!("{open}{}", close.replace("04-14", "04-13")),
        format!("{open}{}", close.replace("CRDT", "NONE")),
        format!("{open}{}", close.replace("0.001", "0.0001")),
        format!("{open}{}", close.replace("0.001", "1000000000000")),
        format!("{open}{}", close.replace("0.001", "-1")),
        format!("{}{close}", open.replace("00:01", "99:01")),
    ] {
        assert!(
            matches!(
                parse_camt_with_balances(document(&bad).as_bytes(), period, |_| Some(3)),
                Err(XmlXsdError::XmlMalformedOrEncoding(_))
            ),
            "{bad}"
        );
    }
    let yen = document(
        &format!("{open}{close}")
            .replace("1.234", "123")
            .replace("0.001", "1")
            .replace("KWD", "JPY"),
    );
    let parsed = parse_camt_with_balances(yen.as_bytes(), period, |_| Some(0))?;
    assert_eq!(parsed[0].daily_balances[&day][0].minor, -123);
    assert_eq!(parsed[0].currency, Some(CurrencyCode::parse("JPY")?));
    Ok(())
}
