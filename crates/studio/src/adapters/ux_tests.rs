use super::{persona::destination, ux::validate};
use serde_json::json;
#[test]
fn assigned_personas_and_accessible_catalog() -> Result<(), Box<dyn std::error::Error>> {
    for (role, key) in [
        ("owner", "studio.owner_cockpit"),
        ("chief_accountant", "studio.chief_workbench"),
        ("cfo", "cfo"),
        ("builtin.accountant", "primary_accountant"),
        ("builtin.treasury_operator", "bank_treasury_operator"),
        ("builtin.payroll_specialist", "hr_payroll"),
        ("department_manager", "warehouse_marketplace"),
        ("builtin.warehouse_manager", "warehouse_marketplace"),
        ("builtin.auditor", "external_auditor"),
        ("org_admin", "org_admin"),
        ("instance_admin", "instance_admin"),
    ] {
        let dest = destination(role).ok_or("missing destination")?;
        if !key.starts_with("studio.") {
            let page = super::persona::section_page(&dest).map_err(|e| e.detail)?;
            let document = &serde_json::to_value(page)?["screen"]["document"];
            assert_eq!(document["schemaJson"]["schemaId"], key);
        }
        let d = serde_json::to_value(dest)?;
        assert_eq!(d["screenKey"], key);
        if role == "org_admin" {
            assert_eq!(d["rowHeightPx"], 28);
        }
        let nav: Vec<&str> = d["navSections"]
            .as_array()
            .ok_or("missing navigation")?
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        validate(&json!({"root":{}}), &nav, false, &[])?;
    }
    assert!(destination("unassigned").is_none());
    Ok(())
}
#[test]
fn rejects_each_ux_violation() {
    for (code, node) in [
        (
            "G-01",
            json!({"children":vec![json!({"component":"AfField"});9]}),
        ),
        ("G-02", json!({})),
        ("G-03", json!({"modalDepth":2})),
        (
            "G-04",
            json!({"actions":[{"emphasis":"primary"},{"emphasis":"primary"}]}),
        ),
        ("G-05", json!({"keyboardAccessible":false})),
        ("G-06", json!({"error":"denied"})),
        ("G-07", json!({"fieldKind":"json"})),
        ("G-08", json!({"clicksToAction":4})),
        (
            "G-09",
            json!({"component":"AfDataGrid","compactViewportPx":559}),
        ),
        ("G-10", json!({"title":"Debit balance"})),
    ] {
        let rail = ["one", "two", "three", "four"];
        let e = validate(
            &json!({"root":node}),
            if code == "G-02" { &rail[..3] } else { &rail },
            true,
            &["debit".into()],
        )
        .unwrap_err();
        assert_eq!(
            (e.status, e.code.as_str(), e.detail.as_str()),
            (422, "aifina.studio.invalid_schema", code)
        );
    }
    let over_rail = ["s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9"];
    let over = validate(&json!({"root":{}}), &over_rail, false, &[]).unwrap_err();
    assert_eq!(
        (over.status, over.code.as_str(), over.detail.as_str()),
        (422, "aifina.studio.invalid_schema", "G-02")
    );
}

#[test]
fn primary_and_treasury_section_endpoints_match_live_routes()
-> Result<(), Box<dyn std::error::Error>> {
    let primary = destination("primary_accountant").ok_or("missing primary_accountant")?;
    let primary_page =
        serde_json::to_value(super::persona::section_page(&primary).map_err(|e| e.detail)?)?;
    assert_eq!(
        primary_page["sectionEndpoints"]["edo"],
        "/api/v1/edo/history"
    );
    assert_eq!(
        primary_page["sectionEndpoints"]["bank_statements"],
        "/api/v2/bank/statements/capabilities"
    );
    assert_eq!(
        primary_page["sectionEndpoints"]["parties"],
        "/api/v1/org/parties"
    );
    assert_eq!(
        primary_page["sectionEndpoints"]["recon"],
        "/api/v1/bank/statements/movements"
    );

    let treasury = destination("bank_treasury_operator").ok_or("missing bank_treasury_operator")?;
    let treasury_page =
        serde_json::to_value(super::persona::section_page(&treasury).map_err(|e| e.detail)?)?;
    assert_eq!(
        treasury_page["sectionEndpoints"]["statements"],
        "/api/v2/bank/statements/capabilities"
    );
    assert_eq!(
        treasury_page["sectionEndpoints"]["payment_drafts"],
        "/api/v1/bank/payment-orders"
    );
    assert_eq!(
        treasury_page["sectionEndpoints"]["calendar"],
        "/api/v1/treasury/calendar"
    );
    assert_eq!(
        treasury_page["sectionEndpoints"]["requests"],
        "/api/v1/treasury/approval-queue"
    );
    Ok(())
}
