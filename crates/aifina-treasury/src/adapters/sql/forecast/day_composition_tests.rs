//! Tests for snapshot-pinned day composition pagination, export drift abort, and profile parity.
use super::*;
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantId};
use aifina_ports::{SqlCell, SqlParam, SqlRow};
use std::collections::BTreeMap;

struct FakeSnapTx {
    rows: Vec<SqlRow>,
    ignore_id_filter: bool,
    switch_after_queries: Option<(usize, SqlRow)>,
    executed: usize,
    queried: usize,
}

impl FakeSnapTx {
    fn new(rows: Vec<SqlRow>) -> Self {
        Self {
            rows,
            ignore_id_filter: false,
            switch_after_queries: None,
            executed: 0,
            queried: 0,
        }
    }
}

impl DualDbSqlTx for FakeSnapTx {
    async fn lock_entity(&mut self, _org_id: &str, _key: &str) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn verify_org(&mut self, _ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn execute(&mut self, _sql: &str, _params: Vec<SqlParam>) -> Result<u64, ProblemDetails> {
        self.executed += 1;
        Err(invalid("read-only test"))
    }
    async fn query_rows(
        &mut self,
        sql: &str,
        params: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        self.queried += 1;
        if let Some((threshold, replacement)) = &self.switch_after_queries
            && self.queried >= *threshold
        {
            return Ok(vec![replacement.clone()]);
        }
        let want_id = if !self.ignore_id_filter && sql.contains("AND id=$5") {
            params.get(4).and_then(|p| match p {
                SqlParam::Text(s) => Some(s.as_str()),
                _ => None,
            })
        } else {
            None
        };
        let out: Vec<SqlRow> = if let Some(id) = want_id {
            self.rows
                .iter()
                .filter(|r| r.to_text_map().get("id").map(String::as_str) == Some(id))
                .cloned()
                .collect()
        } else {
            self.rows.iter().last().cloned().into_iter().collect()
        };
        Ok(out)
    }
}

fn owner_ctx(visible: &str, read_sensitive: bool, policy_epoch: u64) -> TenantCtx {
    TenantCtx {
        org_id: OrgId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        tenant_id: TenantId::generate(),
        session_id: SessionId::generate(),
        active_role_id: "owner".to_owned(),
        policy_epoch,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: visible.to_owned(),
        read_sensitive,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn snap_row(id: &str, first_gap: &str, series: Value, trace: Value) -> SqlRow {
    let mut map = BTreeMap::new();
    map.insert("id".to_owned(), SqlCell::Text(id.to_owned()));
    map.insert("opening".to_owned(), SqlCell::Text("42000000".to_owned()));
    map.insert("reserve".to_owned(), SqlCell::Text("18000000".to_owned()));
    map.insert("low".to_owned(), SqlCell::Text("-12000000".to_owned()));
    map.insert("median".to_owned(), SqlCell::Text("-12000000".to_owned()));
    map.insert("high".to_owned(), SqlCell::Text("-12000000".to_owned()));
    map.insert(
        "first_gap_p10_day".to_owned(),
        SqlCell::Text(first_gap.to_owned()),
    );
    map.insert(
        "first_gap_p50_day".to_owned(),
        SqlCell::Text(first_gap.to_owned()),
    );
    map.insert(
        "first_gap_p90_day".to_owned(),
        SqlCell::Text(first_gap.to_owned()),
    );
    map.insert(
        "daily_series_jcs".to_owned(),
        SqlCell::Text(series.to_string()),
    );
    map.insert(
        "narrative_summary_ru".to_owned(),
        SqlCell::Text("summary".to_owned()),
    );
    map.insert(
        "drilldown_trace_jcs".to_owned(),
        SqlCell::Text(trace.to_string()),
    );
    map.insert(
        "gap_cover_plan_jcs".to_owned(),
        SqlCell::Text("[]".to_owned()),
    );
    SqlRow(map)
}

fn rub(minor: i64) -> Value {
    json!({"minor": minor.to_string(), "currency": "RUB"})
}

fn q_rub(minor: i64) -> Value {
    json!({"p10": rub(minor), "p50": rub(minor), "p90": rub(minor)})
}

fn snap_s7() -> SqlRow {
    snap_row(
        "s7",
        "2026-12-26",
        json!([
            {"day": "2026-12-26", "p10": rub(-2_000_000), "p50": rub(-2_000_000), "p90": rub(-2_000_000)},
            {"day": "2026-12-28", "p10": rub(-12_000_000), "p50": rub(-12_000_000), "p90": rub(-12_000_000)},
            {"day": "2026-12-29", "p10": rub(11_000_000), "p50": rub(11_000_000), "p90": rub(11_000_000)}
        ]),
        json!([
            {"day": "2026-12-26", "sourceId": "pay_26", "reason": "payments_26", "contribution": q_rub(-44_000_000)},
            {"day": "2026-12-28", "sourceId": "pay_28", "reason": "payments_28", "contribution": q_rub(-10_000_000)},
            {"day": "2026-12-29", "sourceId": "rec_29", "reason": "inflow_29", "contribution": q_rub(23_000_000)}
        ]),
    )
}

fn snap_s8() -> SqlRow {
    snap_row(
        "s8",
        "2026-12-28",
        json!([
            {"day": "2026-12-28", "p10": rub(-12_000_000), "p50": rub(-12_000_000), "p90": rub(-12_000_000)}
        ]),
        json!([
            {"day": "2026-12-28", "sourceId": "pay_rent", "reason": "rent", "contribution": q_rub(-18_000_000)},
            {"day": "2026-12-28", "sourceId": "pay_sup", "reason": "supplier", "contribution": q_rub(-36_000_000)}
        ]),
    )
}

#[tokio::test]
async fn e12_and_e21_pinned_day_composition_stops_version_mixing_and_preserves_legacy_read() {
    let ctx = owner_ctx("*", true, 7);
    let mut db = FakeSnapTx::new(vec![snap_s7(), snap_s8()]);

    // E12: s8 rent 180 000 + supplier 360 000 = 540 000 across 2 pages on the exact same snapshot.
    let p1: Value = serde_json::from_str(
        &read_for_profile(
            &mut db,
            &ctx,
            &json!({
                "asOfDay": "2026-12-21",
                "horizonDays": 30,
                "currency": "RUB",
                "day": "2026-12-28",
                "snapshotId": "s8",
                "expectedPolicyEpoch": 7,
                "expectedPurpose": "cash_day_composition",
                "expectedScenario": "p50",
                "offset": 0,
                "limit": 1
            })
            .to_string(),
            ForecastReadProfile::PinnedDayComposition,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(p1["snapshotId"], "s8");
    assert_eq!(p1["dayOpeningBalance"]["minor"], "42000000");
    assert_eq!(p1["dayNetFlow"]["minor"], "-54000000");
    assert_eq!(p1["pageNetFlow"]["minor"], "-18000000");
    assert_eq!(p1["totalCount"], 2);
    assert_eq!(p1["hasMore"], true);
    assert_eq!(p1["complete"], false);
    assert_eq!(p1["policyEpoch"], 7);

    let p2: Value = serde_json::from_str(
        &read_day_composition(
            &mut db,
            &ctx,
            &json!({
                "asOfDay": "2026-12-21",
                "horizonDays": 30,
                "currency": "RUB",
                "day": "2026-12-28",
                "snapshotId": "s8",
                "expectedPolicyEpoch": 7,
                "offset": 1,
                "limit": 1
            })
            .to_string(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(p2["snapshotId"], "s8");
    assert_eq!(p2["hasMore"], false);
    assert_eq!(p2["complete"], true);
    assert_eq!(p2["pageNetFlow"]["minor"], "-36000000");
    assert_eq!(p2["endOffset"], 2);

    // L11-02: out-of-range offset=2 on 2 rows MUST NOT return complete=true!
    let past_end = read_day_composition(
        &mut db,
        &ctx,
        &json!({
            "asOfDay": "2026-12-21",
            "horizonDays": 30,
            "currency": "RUB",
            "day": "2026-12-28",
            "snapshotId": "s8",
            "offset": 2,
            "limit": 1
        })
        .to_string(),
    )
    .await
    .unwrap_err();
    assert_eq!(past_end.status, 422);
    assert_eq!(past_end.code, "aifina.treasury.invalid_pagination_offset");

    // E21: s7 separates 26th (-440 000, open +420 000, close -20 000) and 28th (-100 000, open -20 000, close -120 000).
    let s7_26: Value = serde_json::from_str(
        &read_day_composition(
            &mut db,
            &ctx,
            &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB", "day": "2026-12-26", "snapshotId": "s7"}).to_string(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(s7_26["dayOpeningBalance"]["minor"], "42000000");
    assert_eq!(s7_26["dayNetFlow"]["minor"], "-44000000");
    assert_eq!(s7_26["dayClose"]["p50"]["minor"], "-2000000");
    assert_eq!(s7_26["firstGapDay"], "2026-12-26");
    assert_eq!(s7_26["minimumDay"], "2026-12-28");

    let s7_28: Value = serde_json::from_str(
        &read_day_composition(
            &mut db,
            &ctx,
            &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB", "day": "2026-12-28", "snapshotId": "s7"}).to_string(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(s7_28["dayOpeningBalance"]["minor"], "-2000000");
    assert_eq!(s7_28["dayNetFlow"]["minor"], "-10000000");
    assert_eq!(s7_28["dayClose"]["p50"]["minor"], "-12000000");

    // L11-03: legacy read profile stays compatible on the exact same input store with zero writes.
    let legacy: Value = serde_json::from_str(
        &read_for_profile(
            &mut db,
            &ctx,
            &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB"}).to_string(),
            ForecastReadProfile::LegacyLatest,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(legacy["id"], "s8");
    assert_eq!(db.executed, 0);

    // Mid-export version drift (s8 page 1 -> s7 page 2) aborts with 409 and zero partial output.
    let mut drift_db = FakeSnapTx::new(vec![snap_s8()]);
    drift_db.switch_after_queries = Some((2, snap_s7()));
    let export_err = export_day_composition(
        &mut drift_db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB", "day": "2026-12-28", "snapshotId": "s8", "limit": 1}).to_string(),
    )
    .await
    .unwrap_err();
    assert_eq!(export_err.status, 409);
    assert_eq!(export_err.code, "aifina.treasury.snapshot_version_changed");
    assert_eq!(drift_db.executed, 0);

    // Clean full export reconciles 180 000 + 360 000 = 540 000 across 2 pages.
    let mut clean_db = FakeSnapTx::new(vec![snap_s8()]);
    let exported: Value = serde_json::from_str(
        &export_day_composition(
            &mut clean_db,
            &ctx,
            &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB", "day": "2026-12-28", "snapshotId": "s8", "limit": 1}).to_string(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(exported["complete"], true);
    assert_eq!(exported["totalCount"], 2);
    assert_eq!(exported["dayNetFlow"]["minor"], "-54000000");
    assert_eq!(exported["items"].as_array().unwrap().len(), 2);
    assert_eq!(clean_db.executed, 0);

    // Missing pinned s7 -> 404 (no silent fallback to s8).
    let mut only_s8 = FakeSnapTx::new(vec![snap_s8()]);
    let missing = read_day_composition(
        &mut only_s8,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB", "day": "2026-12-28", "snapshotId": "s7"}).to_string(),
    )
    .await
    .unwrap_err();
    assert_eq!(missing.status, 404);
    assert_eq!(missing.code, "aifina.treasury.forecast_missing");
}

#[tokio::test]
async fn day_composition_enforces_pin_on_continuation_epoch_scope_day_and_currency() {
    let mut db = FakeSnapTx::new(vec![snap_s8()]);
    let ctx = owner_ctx("*", true, 7);

    // L11-01: offset > 0 without snapshotId MUST fail before querying DB!
    let unpinned = read_day_composition(
        &mut db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB", "day": "2026-12-28", "offset": 1, "limit": 1}).to_string(),
    )
    .await
    .unwrap_err();
    assert_eq!(unpinned.status, 422);
    assert_eq!(unpinned.code, "aifina.treasury.snapshot_pin_required");
    assert_eq!(db.queried, 0);

    // Mismatched expectedPolicyEpoch -> 403 before querying DB.
    let epoch_err = read_day_composition(
        &mut db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB", "day": "2026-12-28", "snapshotId": "s8", "expectedPolicyEpoch": 6}).to_string(),
    )
    .await
    .unwrap_err();
    assert_eq!(epoch_err.status, 403);
    assert_eq!(epoch_err.code, "aifina.authz.policy_epoch_mismatch");
    assert_eq!(db.queried, 0);

    // Restricted scope -> 403 before querying DB.
    let restricted = owner_ctx("dir_a", true, 7);
    let err = read_day_composition(
        &mut db,
        &restricted,
        &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB", "day": "2026-12-28", "snapshotId": "s8"}).to_string(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, 403);
    assert_eq!(db.queried, 0);

    // Missing day -> 404 (no silent date substitution).
    let missing_day = read_day_composition(
        &mut db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB", "day": "2026-12-26", "snapshotId": "s8"}).to_string(),
    )
    .await
    .unwrap_err();
    assert_eq!(missing_day.status, 404);
    assert_eq!(missing_day.code, "aifina.treasury.forecast_day_missing");

    // Mixed currency in trace -> 422 fail-closed.
    let mut mixed_db = FakeSnapTx::new(vec![snap_row(
        "s_mix",
        "2026-12-28",
        json!([{"day": "2026-12-28", "p10": rub(-100), "p50": rub(-100), "p90": rub(-100)}]),
        json!([{"day": "2026-12-28", "reason": "fx_bad", "contribution": {"p10": {"minor": "-100", "currency": "EUR"}, "p50": {"minor": "-100", "currency": "EUR"}, "p90": {"minor": "-100", "currency": "EUR"}}}]),
    )]);
    let bad_fx = read_day_composition(
        &mut mixed_db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB", "day": "2026-12-28", "snapshotId": "s_mix"}).to_string(),
    )
    .await
    .unwrap_err();
    assert_eq!(bad_fx.status, 422);

    // Export without snapshotId -> 422 before querying DB.
    let unpinned_export = export_day_composition(
        &mut db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB", "day": "2026-12-28"}).to_string(),
    )
    .await
    .unwrap_err();
    assert_eq!(unpinned_export.status, 422);
    assert_eq!(
        unpinned_export.code,
        "aifina.treasury.snapshot_pin_required"
    );
}
