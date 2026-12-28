//! Regression tests for L08a cockpit provenance, trace reconciliation, E10, E21, and rollback.
#[path = "cockpit_tests_guards.rs"]
mod guards;

use super::*;
use crate::adapters::sql::forecast::read_day_composition;
use crate::forecast::{query::WorkCalendar, tax_piggy_bank::ScheduledOutflow};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, Money, SessionId, TenantId, canonicalize_jcs_string,
};
use aifina_ports::{SqlCell, SqlParam, SqlRow};
use serde_json::json;
use std::collections::BTreeMap;

pub(super) struct NoopRules;
impl ForecastTaxRules for NoopRules {
    fn jurisdiction(&self) -> &'static str {
        "RU"
    }
    fn is_working(&self, day_kind: &str) -> Result<bool, ProblemDetails> {
        Ok(day_kind == "WORKING")
    }
    fn outstanding_tax(
        &self,
        obligation: Money,
        reserved_minor: i64,
    ) -> Result<Money, ProblemDetails> {
        Money::new(
            (obligation.minor - reserved_minor).max(0),
            obligation.currency,
        )
        .map_err(invalid)
    }
    fn verify_due(
        &self,
        _calendar: &WorkCalendar,
        _first: BusinessDate,
        _end: BusinessDate,
        _row: &ScheduledOutflow,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
}

pub(super) struct FakeCockpitTx {
    pub snapshots: Vec<SqlRow>,
    pub ignore_id_filter: bool,
    pub executed: usize,
    pub queried: usize,
    pub currency: &'static str,
    pub bank_status: &'static str,
    pub include_bank_cash: bool,
    pub include_eur_account: bool,
    pub current_opening_minor: i64,
    pub prior_opening_minor: Option<i64>,
    pub fail_prior_query: bool,
    pub profit_minor: i64,
}

impl FakeCockpitTx {
    pub(super) fn healthy(snapshots: Vec<SqlRow>) -> Self {
        Self {
            snapshots,
            ignore_id_filter: false,
            executed: 0,
            queried: 0,
            currency: "RUB",
            bank_status: "CONFIRMED",
            include_bank_cash: true,
            include_eur_account: false,
            current_opening_minor: 42_000_000,
            prior_opening_minor: Some(48_500_000),
            fail_prior_query: false,
            profit_minor: 15_000_000,
        }
    }
}

fn text_row(pairs: Vec<(&str, &str)>) -> SqlRow {
    let mut map = BTreeMap::new();
    for (k, v) in pairs {
        map.insert(k.to_owned(), SqlCell::Text(v.to_owned()));
    }
    SqlRow(map)
}

pub(super) fn snap_row(
    id: &str,
    opening: i64,
    min_p50: i64,
    first_gap_day: &str,
    series: Value,
    trace: Value,
) -> Result<SqlRow, ProblemDetails> {
    let series_str = canonicalize_jcs_string(&series).map_err(invalid)?;
    let trace_str = canonicalize_jcs_string(&trace).map_err(invalid)?;
    let opening_str = opening.to_string();
    let min_str = min_p50.to_string();
    Ok(text_row(vec![
        ("id", id),
        ("opening", &opening_str),
        ("reserve", "0"),
        ("low", &min_str),
        ("median", &min_str),
        ("high", &min_str),
        ("first_gap_p10_day", first_gap_day),
        ("first_gap_p50_day", first_gap_day),
        ("first_gap_p90_day", first_gap_day),
        ("daily_series_jcs", &series_str),
        ("narrative_summary_ru", "test summary"),
        ("drilldown_trace_jcs", &trace_str),
        ("gap_cover_plan_jcs", "[]"),
    ]))
}

impl DualDbSqlTx for FakeCockpitTx {
    async fn lock_entity(&mut self, _org_id: &str, _key: &str) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn verify_org(&mut self, _ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn execute(&mut self, _sql: &str, _params: Vec<SqlParam>) -> Result<u64, ProblemDetails> {
        self.executed += 1;
        Err(invalid("read-only cockpit test must never write"))
    }
    async fn query_rows(
        &mut self,
        sql: &str,
        params: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        self.queried += 1;
        if sql.contains("functional_currency") {
            return Ok(vec![text_row(vec![("functional_currency", self.currency)])]);
        }
        if sql.contains("trs_cash_forecast_snap") {
            let want_id = if !self.ignore_id_filter && sql.contains("AND id=$5") {
                params.get(4).and_then(|p| match p {
                    SqlParam::Text(s) => Some(s.as_str()),
                    _ => None,
                })
            } else {
                None
            };
            if let Some(id) = want_id {
                return Ok(self
                    .snapshots
                    .iter()
                    .filter(|r| r.to_text_map().get("id").map(String::as_str) == Some(id))
                    .cloned()
                    .collect());
            }
            return Ok(self.snapshots.iter().last().cloned().into_iter().collect());
        }
        if sql.contains("profit") {
            let p = self.profit_minor.to_string();
            return Ok(vec![text_row(vec![("profit", &p)])]);
        }
        if sql.contains("WITH owner AS") {
            let as_of = params
                .get(3)
                .and_then(|p| match p {
                    SqlParam::Text(s) => Some(s.as_str()),
                    _ => None,
                })
                .unwrap_or("2026-12-21");
            let is_prior = as_of == "2026-12-14";
            if is_prior && self.fail_prior_query {
                return Err(ProblemDetails::from_code(
                    "aifina.treasury.prior_unavailable",
                    "Prior period unavailable",
                )
                .with_status(404));
            }
            let mut rows = vec![text_row(vec![("kind", "jurisdiction"), ("status", "RU")])];
            if self.include_eur_account {
                rows.push(text_row(vec![
                    ("kind", "source_status"),
                    ("id", "bnk_01J00000000000000000000002"),
                    ("tag", "EUR"),
                    ("held", "currency_account"),
                    ("igk_contract_id", "OUTSIDE_COVERAGE"),
                    ("status", "OUTSIDE_COVERAGE"),
                ]));
            }
            if !self.include_bank_cash {
                return Ok(rows);
            }
            let opening = if is_prior {
                self.prior_opening_minor
                    .unwrap_or(self.current_opening_minor)
            } else {
                self.current_opening_minor
            };
            let opening_str = opening.to_string();
            let bank_id = "bnk_01J00000000000000000000001";
            let coverage =
                if self.bank_status == "CONFIRMED" || self.bank_status == "CONFIRMED_ZERO" {
                    "COVERED"
                } else {
                    "PARTIAL"
                };
            let terms = json!({
                "art76Frozen": {"minor": "0", "currency": self.currency},
                "irreducibleMin": {"minor": "0", "currency": self.currency},
                "fullDebitStop": false
            })
            .to_string();
            rows.push(text_row(vec![
                ("kind", "source_status"),
                ("id", bank_id),
                ("tag", as_of),
                ("held", "bank_account"),
                ("igk_contract_id", coverage),
                ("maturity", as_of),
                ("status", self.bank_status),
            ]));
            rows.push(text_row(vec![
                ("kind", "cash"),
                ("id", bank_id),
                ("tag", "51"),
                ("amount", &opening_str),
                ("held", "0"),
                (
                    "status",
                    if coverage == "COVERED" {
                        "RECONCILED"
                    } else {
                        "STALE"
                    },
                ),
                ("terms", &terms),
            ]));
            return Ok(rows);
        }
        Ok(Vec::new())
    }
}

pub(super) fn owner_ctx(read_sensitive: bool, scope: &str, policy_epoch: u64) -> TenantCtx {
    TenantCtx {
        org_id: OrgId::from_parts(1, 0, 1),
        actor_id: ActorId::from_parts(1, 0, 1),
        actor_kind: ActorKind::Human,
        tenant_id: TenantId::from_parts(1, 0, 1),
        session_id: SessionId::from_parts(1, 0, 1),
        active_role_id: "owner".into(),
        policy_epoch,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::from_parts(1, 0, 1),
        visible_direction_ids: scope.into(),
        read_sensitive,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

pub(super) fn money_json(minor: i64) -> Value {
    json!({"currency": "RUB", "minor": minor.to_string()})
}

fn contiguous_series(
    as_of: &str,
    horizon: i32,
    changes: &[(i32, i64)],
) -> Result<Value, ProblemDetails> {
    let base = BusinessDate::parse(as_of).map_err(invalid)?;
    let mut points = Vec::with_capacity(horizon as usize);
    let mut current = changes.first().map_or(0, |c| c.1);
    for offset in 1..=horizon {
        for &(day_offset, balance) in changes {
            if offset == day_offset {
                current = balance;
            }
        }
        let d = base.checked_add_days(offset).map_err(invalid)?.to_string();
        let m = money_json(current);
        points.push(json!({"day": d, "p10": m, "p50": m, "p90": m}));
    }
    Ok(Value::Array(points))
}

pub(super) fn e7_series() -> Result<Value, ProblemDetails> {
    contiguous_series(
        "2026-12-21",
        30,
        &[
            (1, 42_000_000),
            (5, -2_000_000),
            (7, -12_000_000),
            (8, 11_000_000),
        ],
    )
}

pub(super) fn e7_snapshot_row() -> Result<SqlRow, ProblemDetails> {
    let trace = json!([
        {"day": "2026-12-26", "sourceId": "pay_01", "reason": "payment_request", "contribution": {"p10": money_json(-44_000_000), "p50": money_json(-44_000_000), "p90": money_json(-44_000_000)}},
        {"day": "2026-12-28", "sourceId": "pay_02", "reason": "payment_request", "contribution": {"p10": money_json(-10_000_000), "p50": money_json(-10_000_000), "p90": money_json(-10_000_000)}},
        {"day": "2026-12-29", "sourceId": "doc_01", "reason": "ar_collection", "contribution": {"p10": money_json(23_000_000), "p50": money_json(23_000_000), "p90": money_json(23_000_000)}},
    ]);
    snap_row(
        "s7",
        42_000_000,
        -12_000_000,
        "2026-12-26",
        e7_series()?,
        trace,
    )
}

pub(super) fn e6_snapshot_row() -> Result<SqlRow, ProblemDetails> {
    let series = contiguous_series("2026-12-21", 30, &[(1, 42_000_000), (7, -12_000_000)])?;
    let trace = json!([
        {"day": "2026-12-28", "sourceId": "pay_99", "reason": "payment_request", "contribution": {"p10": money_json(-54_000_000), "p50": money_json(-54_000_000), "p90": money_json(-54_000_000)}},
    ]);
    snap_row("s8", 42_000_000, -12_000_000, "2026-12-28", series, trace)
}

#[tokio::test]
async fn e21_separates_s7_s8_rejects_corrupted_trace_and_recovers_on_s8()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = owner_ctx(true, "*", 1);
    let mut db = FakeCockpitTx::healthy(vec![e7_snapshot_row()?]);
    let req_s7 = json!({"asOfDay": "2026-12-21", "snapshotId": "s7", "includeComparison": false})
        .to_string();

    // 1. Verified s7 with full evidence.
    let (s7, ev7) = load_verified_with_evidence(
        &mut db,
        &ctx,
        &req_s7,
        "gl_51",
        &NoopRules,
        "SELECT 0 AS profit",
        "SELECT 1 WHERE 0",
    )
    .await?;
    let link7 = s7.drilldown_link().ok_or("expected verified link for s7")?;
    assert_eq!(link7.snapshot_id, "s7");
    assert_eq!(
        link7
            .first_deficit
            .map(|d| (d.day.to_string(), d.amount.minor)),
        Some(("2026-12-26".into(), -2_000_000))
    );
    assert_eq!(
        link7.minimum.map(|d| (d.day.to_string(), d.amount.minor)),
        Some(("2026-12-28".into(), -12_000_000))
    );
    assert!(ev7.series_verified && ev7.trace_reconciled && ev7.completeness_confident);
    assert!(ev7.drilldown_allowed && ev7.confident_conclusion_allowed);
    assert_eq!(ev7.permissions_version, "epoch:1");
    assert_eq!(ev7.rules_version, "RU");
    assert_eq!(ev7.source_as_of, Some(BusinessDate::new(2026, 12, 21)?));

    // 2. Publish s8 between reads: s7 still shows -100 000 RUB on 28 Dec, s8 shows -540 000 RUB.
    db.snapshots.push(e6_snapshot_row()?);
    let comp_s7: Value = serde_json::from_str(
        &read_day_composition(
            &mut db,
            &ctx,
            &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB", "day": "2026-12-28", "snapshotId": "s7"}).to_string(),
        )
        .await?,
    )?;
    assert_eq!(comp_s7["snapshotId"], "s7");
    assert_eq!(comp_s7["dayNetFlow"]["minor"], "-10000000");

    // 3. Drop s7: unavailable state removes link & liquidity.
    db.snapshots
        .retain(|r| r.to_text_map().get("id").map(String::as_str) != Some("s7"));
    let missing = load_verified(
        &mut db,
        &ctx,
        &req_s7,
        "gl_51",
        &NoopRules,
        "SELECT 0 AS profit",
        "SELECT 1 WHERE 0",
    )
    .await?;
    assert!(missing.drilldown_link().is_none());
    assert!(missing.liquidity.is_none());
    assert!(matches!(
        missing.provenance,
        SnapshotProvenance::VersionUnavailable {
            reason_code: "aifina.treasury.forecast_missing",
            retry_allowed: true,
            ..
        }
    ));

    // 4. Buggy adapter returning s8 for s7 -> version_changed.
    db.ignore_id_filter = true;
    let swapped = load_verified(
        &mut db,
        &ctx,
        &req_s7,
        "gl_51",
        &NoopRules,
        "SELECT 0 AS profit",
        "SELECT 1 WHERE 0",
    )
    .await?;
    assert!(swapped.drilldown_link().is_none());
    assert!(matches!(
        swapped.provenance,
        SnapshotProvenance::VersionUnavailable {
            reason_code: "aifina.treasury.snapshot_version_changed",
            ..
        }
    ));

    // 5. Recovery: re-read full s8 with active rights after s7 loss, confirm both dates & 0 writes.
    db.ignore_id_filter = false;
    let (s8, ev8) = load_verified_with_evidence(
        &mut db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "snapshotId": "s8", "includeComparison": false})
            .to_string(),
        "gl_51",
        &NoopRules,
        "SELECT 0 AS profit",
        "SELECT 1 WHERE 0",
    )
    .await?;
    let link8 = s8.drilldown_link().ok_or("expected verified link for s8")?;
    assert_eq!(link8.snapshot_id, "s8");
    assert_eq!(link8.first_deficit, link8.minimum);
    assert_eq!(
        link8.minimum.map(|d| (d.day.to_string(), d.amount.minor)),
        Some(("2026-12-28".into(), -12_000_000))
    );
    assert!(ev8.drilldown_allowed && ev8.trace_reconciled);
    let comp_s8: Value = serde_json::from_str(
        &read_day_composition(
            &mut db,
            &ctx,
            &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB", "day": "2026-12-28", "snapshotId": "s8"}).to_string(),
        )
        .await?,
    )?;
    assert_eq!(comp_s8["snapshotId"], "s8");
    assert_eq!(comp_s8["dayNetFlow"]["minor"], "-54000000");

    // 6. Legacy `load` rollback parity on the exact same DB and rights (no new fields, 0 writes).
    let legacy = load(
        &mut db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "confirmation": false}).to_string(),
        "gl_51",
        &NoopRules,
        "SELECT 0 AS profit",
        "SELECT 1 WHERE 0",
    )
    .await?;
    assert_eq!(legacy.liquidity.free_cash.minor, 42_000_000);
    assert_eq!(legacy.comparison.free_cash.minor, 48_500_000);
    assert_eq!(db.executed, 0);
    Ok(())
}
