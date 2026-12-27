use super::super::{Report, evaluate};
use super::osv_paging::OsvSums;
use super::tests::{
    account_id, build_osv_lines, ctx, osv_request, osv_request_with_layer, raw_leg_with_fx,
};
use crate::reports::trial_balance_osv::OsvRow;
use aifina_core::{CurrencyCode, OrgId};
use serde_json::json;

#[test]
fn osv_cursor_rejects_cross_layer_org_authz_and_tampered_scopes()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = ctx();
    let lines = build_osv_lines(4, 0);

    // Unknown pageVersion & v2 on non-OSV view.
    assert!(Report::compile(&ctx, osv_request(Some("v99"), 80, None, None)).is_err());
    let mut card_req = osv_request(Some("v2"), 80, None, None);
    card_req.view_key = "reports.card".into();
    assert!(Report::compile(&ctx, card_req).is_err());

    // Obtain a genuine BU cursor from page 1 at limit 2.
    let first = evaluate(
        &ctx,
        &Report::compile(
            &ctx,
            osv_request_with_layer(Some("v2"), Some("BU"), 2, None, None),
        )?,
        10,
        lines.clone(),
        vec![],
    )?;
    let bu_cursor = first.next_cursor.ok_or("expected page 1 cursor")?;

    // 1) Legacy v1 rejects v2 cursor.
    let err = evaluate(
        &ctx,
        &Report::compile(
            &ctx,
            osv_request(None, 2, Some(bu_cursor.clone()), Some("10")),
        )?,
        10,
        lines.clone(),
        vec![],
    )
    .expect_err("legacy v1 must reject cursor");
    assert_eq!(err.status, 422);

    // 2) Cross-layer replay (BU cursor into NU / PR / VR / CHECK) rejected before reading rows.
    for other_layer in ["NU", "PR", "VR", "CHECK"] {
        let res = evaluate(
            &ctx,
            &Report::compile(
                &ctx,
                osv_request_with_layer(
                    Some("v2"),
                    Some(other_layer),
                    2,
                    Some(bu_cursor.clone()),
                    Some("10"),
                ),
            )?,
            10,
            vec!["not-valid-json".into()],
            vec![],
        );
        let err = res.expect_err("expected cross-layer cursor rejection");
        assert_eq!(err.status, 422, "layer {other_layer}");
    }

    // 3) Cross-org, policy/staff epoch, role, direction, sensitive, and unit scope shifts rejected.
    let mut other_org = ctx.clone();
    other_org.org_id = OrgId::from_parts(0, 0, 2);
    let mut bumped_policy = ctx.clone();
    bumped_policy.policy_epoch += 1;
    let mut bumped_staff = ctx.clone();
    bumped_staff.staff_epoch += 1;
    let mut other_role = ctx.clone();
    other_role.active_role_id = "auditor".into();
    let mut narrowed_dir = ctx.clone();
    narrowed_dir.visible_direction_ids = "dir_01J00000000000000000000001".into();
    let mut no_sensitive = ctx.clone();
    no_sensitive.read_sensitive = false;
    let mut other_unit = ctx.clone();
    other_unit.operational_unit_id = Some("unit_a".into());
    let mut other_attr = ctx.clone();
    other_attr
        .scope_attrs
        .insert("venue_id".into(), "v1".into());
    for (label, changed_ctx) in [
        ("org", other_org),
        ("policy_epoch", bumped_policy),
        ("staff_epoch", bumped_staff),
        ("role", other_role),
        ("direction", narrowed_dir),
        ("sensitive", no_sensitive),
        ("unit", other_unit),
        ("scope_attr", other_attr),
    ] {
        let res = evaluate(
            &changed_ctx,
            &Report::compile(
                &changed_ctx,
                osv_request_with_layer(
                    Some("v2"),
                    Some("BU"),
                    2,
                    Some(bu_cursor.clone()),
                    Some("10"),
                ),
            )?,
            10,
            vec!["not-valid-json".into()],
            vec![],
        );
        let err = res.expect_err("expected scope mismatch rejection");
        assert_eq!(err.status, 422, "scope shift {label}");

        // Fresh query without stale cursor starts cleanly from page 1.
        let fresh = evaluate(
            &changed_ctx,
            &Report::compile(
                &changed_ctx,
                osv_request_with_layer(Some("v2"), Some("BU"), 2, None, None),
            )?,
            10,
            lines.clone(),
            vec![],
        )?;
        assert_eq!(fresh.data["rows"].as_array().ok_or("fresh rows")?.len(), 2);
    }

    // 4) Structurally tampered cursors (wrong book, currency, period, layer, off-bit, ULID, tag).
    let (sort_part, ulid_part) = bu_cursor.rsplit_once('|').ok_or("cursor split")?;
    let mut parts: Vec<&str> = sort_part.split('/').collect();
    assert_eq!(parts.len(), 9);
    let mutations: [(usize, &str); 6] = [
        (1, "2026-02-01"),
        (3, "9"),
        (4, "MGMT"),
        (5, "USD"),
        (6, "NU"),
        (7, "00000000000000000000000000000000"),
    ];
    for (idx, replacement) in mutations {
        let orig = parts[idx];
        parts[idx] = replacement;
        let bad = format!("{}|{ulid_part}", parts.join("/"));
        parts[idx] = orig;
        let err = evaluate(
            &ctx,
            &Report::compile(&ctx, osv_request(Some("v2"), 2, Some(bad), Some("10")))?,
            10,
            vec!["not-valid-json".into()],
            vec![],
        )
        .expect_err("expected tampered cursor rejection");
        assert_eq!(err.status, 422);
    }
    let mismatched_ulid = format!("{sort_part}|{}", account_id(99));
    assert!(
        evaluate(
            &ctx,
            &Report::compile(
                &ctx,
                osv_request(Some("v2"), 2, Some(mismatched_ulid), Some("10"))
            )?,
            10,
            vec!["not-valid-json".into()],
            vec![],
        )
        .is_err()
    );
    // Watermark mismatch caught at compile time.
    assert!(
        Report::compile(
            &ctx,
            osv_request(Some("v2"), 2, Some(bu_cursor), Some("11"))
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn osv_v2_rejects_mixed_currency_cur_layer_and_preserves_bu_currency()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = ctx();
    let lines = vec![
        raw_leg_with_fx(1, 1, &account_id(1), "active", "debit", 9_000, 100, "USD"),
        raw_leg_with_fx(1, 2, &account_id(2), "passive", "credit", 9_000, 100, "USD"),
        raw_leg_with_fx(2, 3, &account_id(3), "active", "debit", 500, 500, "RUB"),
        raw_leg_with_fx(2, 4, &account_id(4), "passive", "credit", 500, 500, "RUB"),
    ];

    // 1) pageVersion "v2" + layer "CUR" is rejected before producing any response or totals.
    let err = Report::compile(
        &ctx,
        osv_request_with_layer(Some("v2"), Some("CUR"), 2, None, None),
    )
    .err()
    .ok_or("v2 CUR must be rejected")?;
    assert_eq!(err.status, 422);
    assert!(err.detail.contains("CUR"));

    // 2) Defense-in-depth: OsvSums rejects adding a foreign currency row directly.
    let mut sums = OsvSums::new(CurrencyCode::RUB);
    let err = sums
        .add(CurrencyCode::USD, &OsvRow::default())
        .expect_err("OsvSums must reject mismatched currency");
    assert_eq!(err.status, 422);

    // 3) Functional BU layer with mixed transaction currencies (USD & RUB) pages strictly in RUB.
    let p1 = evaluate(
        &ctx,
        &Report::compile(
            &ctx,
            osv_request_with_layer(Some("v2"), Some("BU"), 2, None, None),
        )?,
        10,
        lines.clone(),
        vec![],
    )?;
    assert_eq!(
        p1.data["totals"]["turnoverDr"],
        json!({"minor": "9500", "currency": "RUB"})
    );
    assert_eq!(
        p1.data["totals"]["turnoverCr"],
        json!({"minor": "9500", "currency": "RUB"})
    );
    let p2 = evaluate(
        &ctx,
        &Report::compile(
            &ctx,
            osv_request_with_layer(Some("v2"), Some("BU"), 2, p1.next_cursor, Some("10")),
        )?,
        10,
        lines.clone(),
        vec![],
    )?;
    assert_eq!(p2.data["rows"].as_array().ok_or("p2 rows")?.len(), 2);
    assert_eq!(p2.next_cursor, None);
    assert_eq!(p2.data["totals"], p1.data["totals"]);

    // 4) Legacy v1 CUR continues to emit per-row transaction currencies without mixing totals.
    let legacy_cur = evaluate(
        &ctx,
        &Report::compile(
            &ctx,
            osv_request_with_layer(None, Some("CUR"), 10, None, None),
        )?,
        10,
        lines,
        vec![],
    )?;
    let cur_rows = legacy_cur.data["rows"]
        .as_array()
        .ok_or("legacy cur rows")?;
    assert_eq!(cur_rows.len(), 4);
    assert_eq!(cur_rows[0]["turnoverDr"]["currency"], "USD");
    assert_eq!(cur_rows[2]["turnoverDr"]["currency"], "RUB");
    Ok(())
}
