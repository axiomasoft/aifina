use super::super::{Report, evaluate};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use aifina_ports::QueryRequest;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) fn ctx() -> TenantCtx {
    TenantCtx {
        org_id: OrgId::from_parts(0, 0, 1),
        tenant_id: TenantId::from_parts(0, 0, 1),
        actor_id: ActorId::from_parts(0, 0, 1),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(0, 0, 1),
        correlation_id: CommandReceiptId::from_parts(0, 0, 1),
        policy_epoch: 1,
        staff_epoch: 1,
        active_role_id: "chief_accountant".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

pub(super) fn account_id(n: u64) -> String {
    format!("acc_01J{n:023}")
}

fn raw_leg(
    seq: u64,
    line_id: u64,
    account: &str,
    kind: &str,
    side: &str,
    minor: i64,
    currency: &str,
) -> String {
    raw_leg_with_fx(seq, line_id, account, kind, side, minor, minor, currency)
}

#[expect(
    clippy::too_many_arguments,
    reason = "test fixture helper for FX leg construction"
)]
pub(super) fn raw_leg_with_fx(
    seq: u64,
    line_id: u64,
    account: &str,
    kind: &str,
    side: &str,
    base_minor: i64,
    tx_minor: i64,
    tx_currency: &str,
) -> String {
    json!([
        seq,
        "2026-03-10",
        format!("jln_{line_id:026}"),
        account,
        kind,
        side,
        null,
        null,
        base_minor,
        base_minor,
        tx_minor,
        tx_currency,
        format!("jrn_{seq:026}"),
        null,
        "RSBU",
        format!("grp_{seq:026}"),
        "IDENTICAL",
        null,
        null
    ])
    .to_string()
}

/// Build `count` distinct accounts in ascending ID order.
/// For `count == 161`, position 81 (index 80) carries 340,50 RUB debit/closing
/// while all other accounts carry 100 minor units balanced across peers.
pub(super) fn build_osv_lines(count: usize, off_balance_tail: usize) -> Vec<String> {
    assert!(count >= 2);
    let on_count = count - off_balance_tail;
    let mut lines = Vec::new();
    let (mut seq, mut lid) = (1u64, 1u64);
    let receipt_idx = if count >= 81 { 80 } else { on_count - 1 };
    let mut push_pair = |dr: String, dr_kind: &str, cr: String, cr_kind: &str, amount: i64| {
        lines.push(raw_leg(seq, lid, &dr, dr_kind, "debit", amount, "RUB"));
        lines.push(raw_leg(seq, lid + 1, &cr, cr_kind, "credit", amount, "RUB"));
        lid += 2;
        seq += 1;
    };
    let mut i = 0;
    while i < on_count {
        if i + 1 < on_count {
            let amount = if i == receipt_idx || i + 1 == receipt_idx {
                34_050
            } else {
                100
            };
            let (dr_idx, cr_idx) = if i + 1 == receipt_idx {
                (i + 2, i + 1)
            } else {
                (i + 1, i + 2)
            };
            push_pair(
                account_id(dr_idx as u64),
                "active",
                account_id(cr_idx as u64),
                "passive",
                amount,
            );
            i += 2;
        } else {
            push_pair(
                account_id((i + 1) as u64),
                "active",
                account_id(1),
                "active",
                100,
            );
            i += 1;
        }
    }
    for j in 0..off_balance_tail {
        push_pair(
            account_id((on_count + j + 1) as u64),
            "off_balance",
            account_id(999_000 + j as u64),
            "off_balance_bridge",
            50,
        );
    }
    lines
}

pub(super) fn osv_request_with_layer(
    page_version: Option<&str>,
    layer: Option<&str>,
    limit: u32,
    cursor: Option<String>,
    pin: Option<&str>,
) -> QueryRequest {
    let mut filters = json!({
        "bookCode": "RSBU",
        "currency": "RUB",
        "period": {"start": "2026-03-01", "end": "2026-03-31"}
    });
    if let Some(v) = page_version {
        filters["pageVersion"] = json!(v);
    }
    if let Some(l) = layer {
        filters["layer"] = json!(l);
    }
    if let Some(wm) = pin {
        filters["pinnedWatermark"] = json!(wm);
    }
    QueryRequest {
        view_key: "reports.osv".into(),
        filters,
        limit,
        cursor,
    }
}

pub(super) fn osv_request(
    page_version: Option<&str>,
    limit: u32,
    cursor: Option<String>,
    pin: Option<&str>,
) -> QueryRequest {
    osv_request_with_layer(page_version, None, limit, cursor, pin)
}

#[test]
fn osv_cursor_pages_80_81_and_161_with_pinned_totals() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = ctx();

    // 1) 80 rows: legacy v1 and v2 both succeed in one window and match on core fields.
    let lines_80 = build_osv_lines(80, 0);
    let legacy_80 = evaluate(
        &ctx,
        &Report::compile(&ctx, osv_request(None, 80, None, None))?,
        100,
        lines_80.clone(),
        vec![],
    )?;
    let v2_80 = evaluate(
        &ctx,
        &Report::compile(&ctx, osv_request(Some("v2"), 80, None, None))?,
        100,
        lines_80,
        vec![],
    )?;
    assert_eq!(legacy_80.next_cursor, None);
    assert_eq!(v2_80.next_cursor, None);
    assert_eq!(v2_80.data["totalRows"], 80);
    let lrows = legacy_80.data["rows"].as_array().ok_or("legacy rows")?;
    let vrows = v2_80.data["rows"].as_array().ok_or("v2 rows")?;
    assert_eq!(lrows.len(), 80);
    assert_eq!(vrows.len(), 80);
    for (l, v) in lrows.iter().zip(vrows.iter()) {
        assert_eq!(l["accountId"], v["accountId"]);
        assert_eq!(l["openingDr"], v["openingDr"]);
        assert_eq!(l["turnoverDr"], v["turnoverDr"]);
        assert_eq!(l["turnoverCr"], v["turnoverCr"]);
        assert_eq!(l["closingDr"], v["closingDr"]);
        assert_eq!(l["closingCr"], v["closingCr"]);
    }

    // 2) 81 rows: legacy v1 rejects > 80 and names pageVersion "v2"; v2 returns 80 + 1.
    let lines_81 = build_osv_lines(81, 0);
    let legacy_err = evaluate(
        &ctx,
        &Report::compile(&ctx, osv_request(None, 80, None, None))?,
        101,
        lines_81.clone(),
        vec![],
    )
    .expect_err("legacy v1 must reject 81 rows at limit 80");
    assert_eq!(legacy_err.status, 422);
    assert!(legacy_err.detail.contains("81 > 80"));
    assert!(legacy_err.detail.contains("pageVersion \"v2\""));

    let p1 = evaluate(
        &ctx,
        &Report::compile(&ctx, osv_request(Some("v2"), 80, None, None))?,
        101,
        lines_81.clone(),
        vec![],
    )?;
    assert_eq!(p1.data["rows"].as_array().ok_or("p1")?.len(), 80);
    assert_eq!(p1.data["totalRows"], 81);
    let p2 = evaluate(
        &ctx,
        &Report::compile(
            &ctx,
            osv_request(Some("v2"), 80, p1.next_cursor.clone(), Some("101")),
        )?,
        101,
        lines_81,
        vec![],
    )?;
    assert_eq!(p2.data["rows"].as_array().ok_or("p2")?.len(), 1);
    assert_eq!(p2.next_cursor, None);
    assert_eq!(p2.data["totals"], p1.data["totals"]);

    // 3) 161 rows (K13): 80 + 80 + 1, receipt account at position 81 = 340,50 RUB,
    //    off-balance account at position 161 tracked separately in offBalanceTotals.
    let lines_161 = build_osv_lines(161, 1);
    let mut pages = Vec::new();
    let mut cursor = None;
    let mut pin = None;
    loop {
        let req = osv_request(Some("v2"), 80, cursor.clone(), pin.as_deref());
        let page = evaluate(
            &ctx,
            &Report::compile(&ctx, req)?,
            200,
            lines_161.clone(),
            vec![],
        )?;
        pin = Some(
            page.data["pinnedWatermark"]
                .as_str()
                .ok_or("pin")?
                .to_owned(),
        );
        cursor = page.next_cursor.clone();
        pages.push(page);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(pages.len(), 3);
    let counts: Vec<usize> = pages
        .iter()
        .map(|p| p.data["rows"].as_array().map_or(0, Vec::len))
        .collect();
    assert_eq!(counts, vec![80, 80, 1]);

    let expected_totals = &pages[0].data["totals"];
    let expected_off_totals = &pages[0].data["offBalanceTotals"];
    assert_eq!(
        expected_off_totals["turnoverDr"],
        json!({"minor": "50", "currency": "RUB"})
    );
    assert_eq!(expected_totals["turnoverDr"], expected_totals["turnoverCr"]);

    let mut seen_keys = BTreeSet::new();
    let mut all_rows: Vec<&Value> = Vec::new();
    for page in &pages {
        assert_eq!(page.data["pinnedWatermark"], "200");
        assert_eq!(page.data["layer"], "BU");
        assert_eq!(page.data["totalRows"], 161);
        assert_eq!(&page.data["totals"], expected_totals);
        assert_eq!(&page.data["offBalanceTotals"], expected_off_totals);
        for row in page.data["rows"].as_array().ok_or("rows")? {
            let key = row["sortKey"].as_str().ok_or("sortKey")?.to_owned();
            assert!(seen_keys.insert(key), "duplicate row key");
            all_rows.push(row);
        }
    }
    assert_eq!(all_rows.len(), 161);
    let row_81 = all_rows[80];
    assert_eq!(row_81["accountId"], account_id(81));
    assert_eq!(
        row_81["openingDr"],
        json!({"minor": "0", "currency": "RUB"})
    );
    assert_eq!(
        row_81["openingCr"],
        json!({"minor": "0", "currency": "RUB"})
    );
    assert_eq!(
        row_81["turnoverDr"],
        json!({"minor": "34050", "currency": "RUB"})
    );
    assert_eq!(
        row_81["closingDr"],
        json!({"minor": "34050", "currency": "RUB"})
    );
    let row_161 = all_rows[160];
    assert_eq!(row_161["accountId"], account_id(161));
    assert_eq!(row_161["offBalance"], true);
    assert_eq!(
        row_161["turnoverDr"],
        json!({"minor": "50", "currency": "RUB"})
    );

    // Verify cursor past final row returns empty window with identical snapshot checksums.
    let last_sort = row_161["sortKey"].as_str().ok_or("last sortKey")?;
    let last_cursor = format!("{last_sort}|{}", row_161["accountId"].as_str().ok_or("id")?);
    let empty = evaluate(
        &ctx,
        &Report::compile(
            &ctx,
            osv_request(Some("v2"), 80, Some(last_cursor), Some("200")),
        )?,
        200,
        lines_161,
        vec![],
    )?;
    assert_eq!(empty.data["rows"].as_array().ok_or("empty")?.len(), 0);
    assert_eq!(empty.next_cursor, None);
    assert_eq!(empty.data["totalRows"], 161);
    assert_eq!(&empty.data["totals"], expected_totals);
    Ok(())
}
