use super::shift::{SaleKind, Tender, project};
use aifina_core::{CurrencyCode, OrgTimeZone};
#[test]
fn shift_parts_balance_by_tender() -> Result<(), Box<dyn std::error::Error>> {
    let raw = include_str!("shift_close.json");
    let opened = "2026-06-30T20:00:00Z".parse()?;
    let zone = OrgTimeZone::parse("Europe/Moscow")?;
    let parse = |s: &str| project(s.as_bytes(), opened, &zone, CurrencyCode::RUB);
    let shift = parse(raw)?;
    assert_eq!(shift.parts.len(), 2);
    let first = &shift.parts[&"2026-06-30".parse()?][0];
    let last = &shift.parts[&"2026-07-01".parse()?][0];
    let figures = |r: &super::shift::Receipt| (r.sales, r.net, r.settlements);
    assert_eq!(figures(first), ([100, 0, 20], [20, 80, 0], [20, 0]));
    assert_eq!(figures(last), ([0, 100, 0], [0, -10, 75], [0, 25]));
    let r = &last.refunds[0];
    assert_eq!(
        (r.sale_kind, r.tender),
        (SaleKind::RetailResale, Tender::Card)
    );
    assert_eq!(r.orig_rrn.as_deref(), Some("616400112233"));
    assert!(parse(&raw.replacen("\"70\"", "\"71\"", 1)).is_err());
    Ok(())
}

#[test]
fn card_rrn_is_scoped_to_terminal_across_receipt_dates() -> Result<(), Box<dyn std::error::Error>> {
    use serde_json::json;
    let mut v: serde_json::Value = serde_json::from_str(include_str!("shift_close.json"))?;
    let zone = OrgTimeZone::parse("Europe/Moscow")?;
    let opened = "2026-06-30T20:00:00Z".parse()?;
    v["tenders"]["cardAcquiringMinor"] = json!("145");
    v["tenders"]["sbpMinor"] = json!("0");
    v["receipts"][1]["tenders"]["cardAcquiringMinor"] = json!("65");
    v["receipts"][1]["tenders"]["sbpMinor"] = json!("0");
    for terminal in ["T2", "T1"] {
        let slip = json!({"kind":"CARD","terminalId":terminal,"rrn":"RRN1","grossMinor":"75"});
        v["slips"][1] = slip.clone();
        v["receipts"][1]["slips"][0] = slip;
        let bytes = aifina_core::canonicalize_jcs_bytes(&v)?;
        let result = project(&bytes, opened, &zone, CurrencyCode::RUB);
        if terminal == "T2" {
            assert_eq!(result?.parts.len(), 2);
        } else {
            let p = result.err().ok_or("duplicate card accepted")?;
            assert_eq!(
                (p.status, p.code.as_str()),
                (422, "aifina.validation.invalid_payload")
            );
        }
    }
    Ok(())
}
