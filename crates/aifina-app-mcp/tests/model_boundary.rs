//! Numeric provenance, scoped payroll access and bounded model context.
use aifina_app_mcp::{
    catalog::SCHEMA,
    policy::{SafePageBuilder, Taint, ZeroRawNumberValidator, filters, guard},
};
use aifina_core::WireMoney;
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn model_boundaries() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(SCHEMA.len(), 16);
    assert_eq!(SCHEMA[15], "copilot.check_counterparty_risk");
    assert_eq!(
        SCHEMA
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        16
    );
    let ledger: BTreeMap<String, WireMoney> =
        serde_json::from_value(json!({"net1":{"minor":"12500","currency":"USD"}}))?;
    for text in [
        "１２５００",
        "١٢٥٠٠",
        "12\u{200b}500",
        "\u{2060}３",
        "{{metric_ref:fake}}",
        "{{metric_ref:net1}}1",
    ] {
        let e = ZeroRawNumberValidator::validate(text, &ledger).unwrap_err();
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.ai.raw_number_forbidden")
        );
    }
    assert_eq!(
        ZeroRawNumberValidator::validate("Net\u{200b} {{metric_ref:net1}}", &ledger)?,
        "Net {{metric_ref:net1}}"
    );
    for role in ["owner", "accountant", "admin"] {
        let e = filters(&json!({"rows":[{"category":"payroll_compensation"}]}), role).unwrap_err();
        assert_eq!(
            (e.status, e.code.as_str()),
            (403, "aifina.auth.ai_execution_forbidden")
        );
    }
    for role in ["hr_payroll", "chief_accountant"] {
        guard("payroll_compensation", role)?;
    }
    for value in [
        json!({"nested":[12]}),
        json!({"minor":12500,"currency":"USD"}),
    ] {
        assert_eq!(filters(&value, "owner").unwrap_err().status, 422);
    }
    let mut taint = Taint::default();
    assert!(!taint.requires_server_diff());
    for _ in 0..3 {
        taint.external();
        assert!(taint.requires_server_diff())
    }
    let mut rows = vec![json!({"amount":{"minor":"10","currency":"USD"}}); 45000];
    assert!(SafePageBuilder::build(&rows, None::<String>).is_err());
    let page = serde_json::to_value(SafePageBuilder::build(
        &rows,
        Some("mcp://aifina/exports/example"),
    )?)?;
    assert_eq!(page["rows"].as_array().ok_or("rows")?.len(), 15);
    assert_eq!(page["claimCheck"], "mcp://aifina/exports/example");
    assert_eq!(page["total"], json!({"minor":"450000","currency":"USD"}));
    rows[1]["amount"]["currency"] = json!("EUR");
    assert!(SafePageBuilder::build(&rows[..2], None::<String>).is_err());
    Ok(())
}
