use crate::{
    corporate_tax,
    json::{as_obj, parse_json},
    math::PackErr,
    vat_totals, vat201,
};
use alloc::{collections::BTreeMap, format};

#[test]
fn statutory_smoke() -> Result<(), PackErr> {
    let boxes = BTreeMap::from([
        ("AE:VAT201:BOX1B:TAX".into(), 500),
        ("AE:VAT201:BOX3:TAX".into(), 1500),
        ("AE:VAT201:BOX10:TAX".into(), 1500),
    ]);
    assert_eq!(vat_totals(&boxes)?, (2000, 1500, 500));
    let xml = vat201("VAT201", "1", "2026-Q1", &boxes)?;
    assert!(xml.ends_with(b"<Net>500</Net></VAT201>"));
    let tax = |breached: bool, revenue: i64| {
        let v = parse_json(&format!(
            r#"{{"elected_sbr":true,"is_qfzp":false,"mne_group":false,"period_end":"2026-12-31","prior_period_sbr_breached":{breached},"resident":true,"revenue":{{"currency":"AED","minor":"{revenue}"}},"taxable_income":{{"currency":"AED","minor":"50000000"}}}}"#
        ))?;
        corporate_tax(as_obj(&v, "batch")?)
    };
    assert_eq!(tax(false, 300_000_000)?, (0, false));
    let above_limit = tax(false, 300_000_001)?;
    assert_eq!(above_limit, (1_125_000, true));
    assert_eq!(tax(above_limit.1, 100_000_000)?, (1_125_000, true));
    Ok(())
}
