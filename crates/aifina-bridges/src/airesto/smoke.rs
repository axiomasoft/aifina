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
