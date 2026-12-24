//! Plan-vs-fact variance on selected budget revision and organization-timezone boundaries (B39b).
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, CurrencyCode, OrgId, PartyId, PrefixedUlid,
    ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{DualDbSqlTx, SqlCell, SqlParam, SqlRow, ValidatedPaymentOrder58n};
use aifina_treasury::{
    adapters::sql::treasury_requests::{
        PLAN_FACT, PUBLISH, TreasurySqlHost, command, org_local_date_and_month, query,
    },
    dedup::StatementRow,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ORG_A: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J00000000000000000000002";
const DIR_1: &str = "dir_01J00000000000000000000001";
const ART_1: &str = "art_01J00000000000000000000001";
const LIM_1: &str = "lim_01J00000000000000000000001";
const LIM_LEG: &str = "lim_01J00000000000000000000002";
const BRV_1: &str = "brv_01J00000000000000000000001";
const BRV_2: &str = "brv_01J00000000000000000000002";
const BOP_1: &str = "bop_01J00000000000000000000001";
const BOP_2: &str = "bop_01J00000000000000000000002";
const USR_1: &str = "usr_01J00000000000000000000001";

#[derive(Clone)]
struct RevRow {
    id: String,
    limit_id: String,
    revision_no: i64,
    period_month: String,
    period_start_day: String,
    period_end_day: String,
    currency: String,
    plan_limit_minor: i64,
    execution_limit_minor: Option<i64>,
    policy: String,
    execution_policy: Option<String>,
    author_principal_id: String,
    basis_ref: String,
    policy_epoch: i64,
}

#[derive(Clone)]
struct LimitRow {
    id: String,
    currency: String,
    limit_minor: i64,
    policy: String,
    split_status: Option<String>,
    active_revision_id: Option<String>,
    active_revision_no: Option<i64>,
    request_reserved_minor: Option<i64>,
    execution_reserved_minor: Option<i64>,
    executed_minor: Option<i64>,
    legacy_unsplit_reserved_minor: Option<i64>,
}

#[derive(Default)]
struct Store {
    org_id: String,
    limits: BTreeMap<String, LimitRow>,
    revisions: Vec<RevRow>,
    ops: BTreeMap<String, (String, String)>,
}

fn p_str(arg: &SqlParam) -> Option<&str> {
    match arg {
        SqlParam::Text(s) | SqlParam::Json(s) => Some(s.as_str()),
        SqlParam::OptText(s) => s.as_deref(),
        _ => None,
    }
}

fn p_i64(arg: &SqlParam) -> Option<i64> {
    match arg {
        SqlParam::Int(v) => Some(*v),
        SqlParam::OptInt(v) => *v,
        _ => None,
    }
}

fn row_of(pairs: Vec<(&str, Option<String>)>) -> SqlRow {
    let mut map = BTreeMap::new();
    for (k, v) in pairs {
        if let Some(val) = v {
            map.insert(k.to_owned(), SqlCell::Text(val));
        }
    }
    SqlRow(map)
}

fn rev_to_row(r: &RevRow) -> SqlRow {
    row_of(vec![
        ("id", Some(r.id.clone())),
        ("revision_no", Some(r.revision_no.to_string())),
        ("period_month", Some(r.period_month.clone())),
        ("period_start_day", Some(r.period_start_day.clone())),
        ("period_end_day", Some(r.period_end_day.clone())),
        ("currency_code", Some(r.currency.clone())),
        ("plan_limit_minor", Some(r.plan_limit_minor.to_string())),
        (
            "execution_limit_minor",
            r.execution_limit_minor.map(|n| n.to_string()),
        ),
        ("policy", Some(r.policy.clone())),
        ("execution_policy", r.execution_policy.clone()),
        ("author_principal_id", Some(r.author_principal_id.clone())),
        ("basis_ref", Some(r.basis_ref.clone())),
        ("policy_epoch", Some(r.policy_epoch.to_string())),
    ])
}

impl DualDbSqlTx for Store {
    async fn lock_entity(&mut self, _org_id: &str, _key: &str) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn verify_org(&mut self, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        if ctx.org_id.as_str() == self.org_id {
            Ok(())
        } else {
            Err(
                ProblemDetails::from_code("aifina.authz.access_denied", "wrong org")
                    .with_status(403),
            )
        }
    }

    async fn query_rows(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        if sql.starts_with("SELECT a.id FROM ref_direction") {
            let org = p_str(&args[0]).unwrap_or_default();
            return Ok(if org == self.org_id {
                vec![row_of(vec![("id", Some(ART_1.into()))])]
            } else {
                vec![]
            });
        }
        if sql
            .starts_with("SELECT intent_digest, outcome, result_jcs FROM trs_budget_operation_log")
        {
            let key = p_str(&args[1]).unwrap_or_default();
            return Ok(self
                .ops
                .get(key)
                .map(|(d, j)| {
                    row_of(vec![
                        ("intent_digest", Some(d.clone())),
                        ("outcome", Some("APPLIED".into())),
                        ("result_jcs", Some(j.clone())),
                    ])
                })
                .into_iter()
                .collect());
        }
        if sql.starts_with("SELECT id FROM trs_budget_counter") {
            let id = p_str(&args[1]).unwrap_or_default();
            return Ok(self
                .limits
                .get(id)
                .filter(|l| l.split_status.is_some())
                .map(|l| row_of(vec![("id", Some(l.id.clone()))]))
                .into_iter()
                .collect());
        }
        if sql.starts_with("SELECT split_status, active_revision_id") {
            let id = p_str(&args[1]).unwrap_or_default();
            return Ok(self
                .limits
                .get(id)
                .filter(|l| l.split_status.is_some())
                .map(|l| {
                    row_of(vec![
                        ("split_status", l.split_status.clone()),
                        ("active_revision_id", l.active_revision_id.clone()),
                        (
                            "active_revision_no",
                            l.active_revision_no.map(|n| n.to_string()),
                        ),
                    ])
                })
                .into_iter()
                .collect());
        }
        if sql.contains("FROM trs_bdds_limit l JOIN visible v") {
            let id = p_str(&args[3]).unwrap_or_default();
            return Ok(self
                .limits
                .get(id)
                .map(|l| {
                    row_of(vec![
                        ("org_id", Some(self.org_id.clone())),
                        ("id", Some(l.id.clone())),
                        ("direction_id", Some(DIR_1.into())),
                        ("article_id", Some(ART_1.into())),
                        ("period_month", Some("2026-12".into())),
                        ("policy", Some(l.policy.clone())),
                        ("currency_code", Some(l.currency.clone())),
                        ("ceiling", Some(l.limit_minor.to_string())),
                        ("reserved", Some("0".into())),
                        ("consumed", Some("0".into())),
                    ])
                })
                .into_iter()
                .collect());
        }
        if sql.contains("LEFT JOIN trs_budget_counter c ON c.org_id=l.org_id") {
            let org = p_str(&args[0]).unwrap_or_default();
            let id = p_str(&args[3]).unwrap_or_default();
            if org != self.org_id {
                return Ok(vec![]);
            }
            return Ok(self
                .limits
                .get(id)
                .map(|l| {
                    row_of(vec![
                        ("id", Some(l.id.clone())),
                        ("currency_code", Some(l.currency.clone())),
                        ("split_status", l.split_status.clone()),
                        ("active_revision_id", l.active_revision_id.clone()),
                        (
                            "active_revision_no",
                            l.active_revision_no.map(|n| n.to_string()),
                        ),
                        (
                            "request_reserved_minor",
                            l.request_reserved_minor.map(|n| n.to_string()),
                        ),
                        (
                            "execution_reserved_minor",
                            l.execution_reserved_minor.map(|n| n.to_string()),
                        ),
                        ("executed_minor", l.executed_minor.map(|n| n.to_string())),
                        (
                            "legacy_unsplit_reserved_minor",
                            l.legacy_unsplit_reserved_minor.map(|n| n.to_string()),
                        ),
                    ])
                })
                .into_iter()
                .collect());
        }
        if sql.contains("FROM trs_budget_revision r") && sql.contains("AND r.revision_no=$5") {
            let id = p_str(&args[3]).unwrap_or_default();
            let rev_no = p_i64(&args[4]).unwrap_or_default();
            return Ok(self
                .revisions
                .iter()
                .find(|r| r.limit_id == id && r.revision_no == rev_no)
                .map(rev_to_row)
                .into_iter()
                .collect());
        }
        if sql.contains("FROM trs_budget_revision r") && sql.contains("AND r.period_month=$5") {
            let id = p_str(&args[3]).unwrap_or_default();
            let month = p_str(&args[4]).unwrap_or_default();
            return Ok(self
                .revisions
                .iter()
                .filter(|r| r.limit_id == id && r.period_month == month)
                .max_by_key(|r| r.revision_no)
                .map(rev_to_row)
                .into_iter()
                .collect());
        }
        Err(ProblemDetails::from_code("test.unexpected_sql", sql).with_status(500))
    }

    async fn execute(&mut self, sql: &str, args: Vec<SqlParam>) -> Result<u64, ProblemDetails> {
        if sql.starts_with("INSERT INTO trs_bdds_limit") {
            let id = p_str(&args[1]).unwrap_or_default().to_owned();
            if self.limits.contains_key(&id) {
                return Ok(0);
            }
            self.limits.insert(
                id.clone(),
                LimitRow {
                    id,
                    currency: p_str(&args[2]).unwrap_or_default().to_owned(),
                    limit_minor: p_i64(&args[3]).unwrap_or_default(),
                    policy: p_str(&args[4]).unwrap_or_default().to_owned(),
                    split_status: None,
                    active_revision_id: None,
                    active_revision_no: None,
                    request_reserved_minor: None,
                    execution_reserved_minor: None,
                    executed_minor: None,
                    legacy_unsplit_reserved_minor: None,
                },
            );
            return Ok(1);
        }
        if sql.starts_with("INSERT INTO trs_budget_scope") {
            return Ok(1);
        }
        if sql.starts_with("INSERT INTO trs_budget_counter") {
            let id = p_str(&args[0]).unwrap_or_default();
            if let Some(l) = self.limits.get_mut(id) {
                l.split_status = Some("VERIFIED".into());
                l.request_reserved_minor = Some(0);
                l.execution_reserved_minor = Some(0);
                l.executed_minor = Some(0);
            }
            return Ok(1);
        }
        if sql.starts_with("INSERT INTO trs_budget_revision") {
            self.revisions.push(RevRow {
                id: p_str(&args[0]).unwrap_or_default().to_owned(),
                limit_id: p_str(&args[2]).unwrap_or_default().to_owned(),
                revision_no: p_i64(&args[3]).unwrap_or_default(),
                period_month: p_str(&args[4]).unwrap_or_default().to_owned(),
                period_start_day: p_str(&args[5]).unwrap_or_default().to_owned(),
                period_end_day: p_str(&args[6]).unwrap_or_default().to_owned(),
                currency: p_str(&args[7]).unwrap_or_default().to_owned(),
                plan_limit_minor: p_i64(&args[8]).unwrap_or_default(),
                execution_limit_minor: p_i64(&args[9]),
                policy: p_str(&args[10]).unwrap_or_default().to_owned(),
                execution_policy: p_str(&args[11]).map(str::to_owned),
                author_principal_id: p_str(&args[12]).unwrap_or_default().to_owned(),
                basis_ref: p_str(&args[13]).unwrap_or_default().to_owned(),
                policy_epoch: p_i64(&args[14]).unwrap_or_default(),
            });
            return Ok(1);
        }
        if sql.starts_with("UPDATE trs_budget_counter") {
            let id = p_str(&args[1]).unwrap_or_default();
            if let Some(l) = self.limits.get_mut(id) {
                l.active_revision_id = p_str(&args[2]).map(str::to_owned);
                l.active_revision_no = p_i64(&args[3]);
            }
            return Ok(1);
        }
        if sql.starts_with("UPDATE trs_bdds_limit") {
            let id = p_str(&args[1]).unwrap_or_default();
            if let Some(l) = self.limits.get_mut(id) {
                l.limit_minor = p_i64(&args[2]).unwrap_or_default();
                l.policy = p_str(&args[3]).unwrap_or_default().to_owned();
            }
            return Ok(1);
        }
        if sql.starts_with("INSERT INTO trs_budget_operation_log") {
            self.ops.insert(
                p_str(&args[3]).unwrap_or_default().to_owned(),
                (
                    p_str(&args[4]).unwrap_or_default().to_owned(),
                    p_str(&args[10]).unwrap_or_default().to_owned(),
                ),
            );
            return Ok(1);
        }
        Err(ProblemDetails::from_code("test.unexpected_exec", sql).with_status(500))
    }
}

impl TreasurySqlHost for Store {
    fn payer_identifier_scheme(&self) -> &'static str {
        "ru.inn"
    }
    fn bank_ledger_account_sql(&self) -> &'static str {
        "'51'"
    }
    async fn lock_budget(&mut self, _org: &str, _id: &str) -> Result<(), ProblemDetails> {
        Ok(())
    }
    fn validate_payment_order(
        &self,
        _form: &Value,
    ) -> Result<ValidatedPaymentOrder58n, ProblemDetails> {
        Err(ProblemDetails::from_code("test.unused", "unused").with_status(500))
    }
    fn preflight_payee(
        &self,
        _dir: &Path,
        _ctx: &TenantCtx,
        _payee_id: &PartyId,
        _order: &ValidatedPaymentOrder58n,
        _now: i64,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn create_payment_order(
        &mut self,
        _ctx: &TenantCtx,
        _body: &str,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn load_statement_row(
        &mut self,
        _ctx: &TenantCtx,
        _id: &PrefixedUlid,
    ) -> Result<Option<StatementRow>, ProblemDetails> {
        Ok(None)
    }
}

fn ctx(org_str: &str) -> Check<TenantCtx> {
    Ok(TenantCtx {
        tenant_id: TenantId::from_parts(1, 0, 1),
        org_id: org_str.parse::<OrgId>()?,
        actor_id: USR_1.parse::<ActorId>()?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(2, 0, 1),
        active_role_id: "standalone_owner".into(),
        policy_epoch: 7,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::from_parts(3, 0, 1),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: BTreeMap::new(),
    })
}

fn money(minor: i64, cur: CurrencyCode) -> Value {
    json!({"minor": minor.to_string(), "currency": cur.as_str()})
}

#[tokio::test]
async fn z133_midnight_boundary_plan_fact_states_and_replay_snapshot() -> Check {
    // 2026-12-31T20:59:59Z in UTC+3 (+180m) == 2026-12-31 23:59:59 local
    // 2026-12-31T21:30:00Z in UTC+3 (+180m) == 2027-01-01 00:30:00 local
    let before_midnight_ms: i64 = 1_798_750_799_000;
    let after_midnight_ms: i64 = 1_798_752_600_000;
    assert_eq!(
        org_local_date_and_month(before_midnight_ms, 180)?,
        ("2026-12-31".into(), "2026-12".into())
    );
    assert_eq!(
        org_local_date_and_month(after_midnight_ms, 180)?,
        ("2027-01-01".into(), "2027-01".into())
    );

    let mut store = Store {
        org_id: ORG_A.into(),
        ..Default::default()
    };
    let c = ctx(ORG_A)?;

    // Publish Dec v1 (10M) and Jan v2 (12M).
    command(
        &mut store,
        &c,
        PUBLISH,
        &json!({
            "id": LIM_1,
            "revisionId": BRV_1,
            "operationId": BOP_1,
            "directionId": DIR_1,
            "articleId": ART_1,
            "periodMonth": "2026-12",
            "periodStartDay": "2026-12-01",
            "periodEndDay": "2027-01-01",
            "limit": money(10_000_000, CurrencyCode::RUB),
            "policy": "SIGNAL",
            "basisRef": "dec-plan-v1",
            "expectedRevisionNo": null,
            "attemptKey": "attempt-dec-v1",
            "schemaVersion": 1,
            "policyEpoch": 7
        })
        .to_string(),
        before_midnight_ms,
    )
    .await?;

    command(
        &mut store,
        &c,
        PUBLISH,
        &json!({
            "id": LIM_1,
            "revisionId": BRV_2,
            "operationId": BOP_2,
            "directionId": DIR_1,
            "articleId": ART_1,
            "periodMonth": "2027-01",
            "periodStartDay": "2027-01-01",
            "periodEndDay": "2027-02-01",
            "limit": money(12_000_000, CurrencyCode::RUB),
            "policy": "BLOCKING_ESCALATE",
            "executionLimit": money(8_000_000, CurrencyCode::RUB),
            "executionPolicy": "BLOCKING_ESCALATE",
            "basisRef": "jan-plan-v2",
            "expectedRevisionNo": 1,
            "attemptKey": "attempt-jan-v2",
            "schemaVersion": 1,
            "policyEpoch": 7
        })
        .to_string(),
        after_midnight_ms,
    )
    .await?;

    // Set non-zero separated reserves on LIM_1 to confirm reserves are reported distinctly from fact.
    if let Some(l) = store.limits.get_mut(LIM_1) {
        l.request_reserved_minor = Some(2_000_000);
        l.execution_reserved_minor = Some(1_000_000);
        l.executed_minor = Some(6_000_000);
    }

    // 1. Before midnight -> selects December v1, fact 6M, variance -4M.
    let dec_filter = json!({
        "limitId": LIM_1,
        "schemaVersion": 1,
        "asOfEpochMs": before_midnight_ms,
        "orgTzOffsetMinutes": 180,
        "confirmedFact": money(6_000_000, CurrencyCode::RUB),
        "factBasis": "confirmed_bank_debit",
        "factSnapshotId": "snp_b28_dec_31",
        "factEvidenceRefs": ["bnk_tx_02", "bnk_tx_01", "bnk_tx_01"],
        "reconciliationComplete": true
    })
    .to_string();
    let dec: Value = serde_json::from_str(&query(&mut store, &c, PLAN_FACT, &dec_filter).await?)?;
    assert_eq!(dec["asOfLocalDate"], "2026-12-31");
    assert_eq!(dec["periodMonth"], "2026-12");
    assert_eq!(dec["planStatus"], "published");
    assert_eq!(dec["selectedRevision"]["revisionNo"], 1);
    assert_eq!(dec["selectedRevision"]["basisRef"], "dec-plan-v1");
    assert_eq!(dec["plan"]["minor"], "10000000");
    assert_eq!(dec["fact"]["minor"], "6000000");
    assert_eq!(dec["factMinusPlan"]["minor"], "-4000000");
    assert_eq!(dec["varianceSign"], "under_plan");
    assert_eq!(dec["reserves"]["requestReserved"]["minor"], "2000000");
    assert_eq!(dec["reserves"]["executionReserved"]["minor"], "1000000");
    assert_eq!(dec["reserves"]["executed"]["minor"], "6000000");
    assert_eq!(dec["factEvidenceRefs"], json!(["bnk_tx_01", "bnk_tx_02"]));

    // 2. After midnight without explicit periodMonth -> January v2 (12M).
    let jan: Value = serde_json::from_str(
        &query(
            &mut store,
            &c,
            PLAN_FACT,
            &json!({
                "limitId": LIM_1,
                "schemaVersion": 1,
                "asOfEpochMs": after_midnight_ms,
                "orgTzOffsetMinutes": 180
            })
            .to_string(),
        )
        .await?,
    )?;
    assert_eq!(jan["asOfLocalDate"], "2027-01-01");
    assert_eq!(jan["periodMonth"], "2027-01");
    assert_eq!(jan["selectedRevision"]["revisionNo"], 2);
    assert_eq!(jan["plan"]["minor"], "12000000");
    assert_eq!(jan["factStatus"], "missing");
    assert!(jan["factMinusPlan"].is_null());

    // 3. Re-selecting v1 after midnight on the same snapshot yields identical evidence & -4M.
    let v1_replay: Value = serde_json::from_str(
        &query(
            &mut store,
            &c,
            PLAN_FACT,
            &json!({
                "limitId": LIM_1,
                "schemaVersion": 1,
                "periodMonth": "2026-12",
                "revisionNo": 1,
                "asOfEpochMs": after_midnight_ms,
                "orgTzOffsetMinutes": 180,
                "confirmedFact": money(6_000_000, CurrencyCode::RUB),
                "factBasis": "confirmed_bank_debit",
                "factSnapshotId": "snp_b28_dec_31",
                "factEvidenceRefs": ["bnk_tx_01", "bnk_tx_02"],
                "reconciliationComplete": true
            })
            .to_string(),
        )
        .await?,
    )?;
    assert_eq!(v1_replay["asOfLocalDate"], "2027-01-01");
    assert_eq!(v1_replay["activeRevisionNo"], 2);
    assert_eq!(v1_replay["selectedRevision"]["revisionNo"], 1);
    assert_eq!(v1_replay["factMinusPlan"]["minor"], "-4000000");
    assert_eq!(v1_replay["factEvidenceRefs"], dec["factEvidenceRefs"]);
    assert_eq!(v1_replay["factSnapshotId"], "snp_b28_dec_31");

    // 4. Empty plan vs confirmed zero vs incomplete reconciliation.
    let empty_plan: Value = serde_json::from_str(
        &query(
            &mut store,
            &c,
            PLAN_FACT,
            &json!({
                "limitId": LIM_1,
                "periodMonth": "2027-03",
                "confirmedFact": money(0, CurrencyCode::RUB),
                "factBasis": "zero_confirmed_expense",
                "reconciliationComplete": true
            })
            .to_string(),
        )
        .await?,
    )?;
    assert_eq!(empty_plan["planStatus"], "no_plan");
    assert!(empty_plan["plan"].is_null());
    assert!(empty_plan["factMinusPlan"].is_null());
    assert_eq!(empty_plan["factStatus"], "confirmed_zero");

    let zero_vs_plan: Value = serde_json::from_str(
        &query(
            &mut store,
            &c,
            PLAN_FACT,
            &json!({
                "limitId": LIM_1,
                "periodMonth": "2026-12",
                "confirmedFact": money(0, CurrencyCode::RUB),
                "factBasis": "zero_confirmed_expense",
                "reconciliationComplete": true
            })
            .to_string(),
        )
        .await?,
    )?;
    assert_eq!(zero_vs_plan["factStatus"], "confirmed_zero");
    assert_eq!(zero_vs_plan["factMinusPlan"]["minor"], "-10000000");

    let incomplete: Value = serde_json::from_str(
        &query(
            &mut store,
            &c,
            PLAN_FACT,
            &json!({
                "limitId": LIM_1,
                "periodMonth": "2026-12",
                "confirmedFact": money(0, CurrencyCode::RUB),
                "factBasis": "confirmed_bank_debit",
                "reconciliationComplete": false
            })
            .to_string(),
        )
        .await?,
    )?;
    assert_eq!(incomplete["factStatus"], "incomplete_reconciliation");
    assert!(incomplete["fact"].is_null());
    assert!(incomplete["factMinusPlan"].is_null());
    assert!(incomplete["varianceSign"].is_null());

    // 5. Legacy UNSPLIT_LEGACY_HOLD keeps separate reserves null (unknown != 0).
    store.limits.insert(
        LIM_LEG.into(),
        LimitRow {
            id: LIM_LEG.into(),
            currency: "RUB".into(),
            limit_minor: 10_000_000,
            policy: "SIGNAL".into(),
            split_status: Some("UNSPLIT_LEGACY_HOLD".into()),
            active_revision_id: None,
            active_revision_no: None,
            request_reserved_minor: None,
            execution_reserved_minor: None,
            executed_minor: None,
            legacy_unsplit_reserved_minor: Some(9_000_000),
        },
    );
    let legacy: Value = serde_json::from_str(
        &query(
            &mut store,
            &c,
            PLAN_FACT,
            &json!({"limitId": LIM_LEG, "periodMonth": "2026-12"}).to_string(),
        )
        .await?,
    )?;
    assert_eq!(legacy["reserves"]["splitStatus"], "UNSPLIT_LEGACY_HOLD");
    assert!(legacy["reserves"]["requestReserved"].is_null());
    assert_eq!(
        legacy["reserves"]["legacyUnsplitReserved"]["minor"],
        "9000000"
    );

    // 6. Negative guards: period mismatch, currency mismatch, unsupported version, wrong org.
    let err_period = query(
        &mut store,
        &c,
        PLAN_FACT,
        &json!({"limitId": LIM_1, "periodMonth": "2026-12", "revisionNo": 2}).to_string(),
    )
    .await
    .expect_err("period mismatch");
    assert_eq!(err_period.status, 422);

    let err_fx = query(
        &mut store,
        &c,
        PLAN_FACT,
        &json!({
            "limitId": LIM_1,
            "periodMonth": "2026-12",
            "confirmedFact": money(100, CurrencyCode::USD),
            "reconciliationComplete": true
        })
        .to_string(),
    )
    .await
    .expect_err("currency mismatch");
    assert_eq!(err_fx.status, 422);

    let err_ver = query(
        &mut store,
        &c,
        PLAN_FACT,
        &json!({"limitId": LIM_1, "periodMonth": "2026-12", "schemaVersion": 2}).to_string(),
    )
    .await
    .expect_err("unsupported schemaVersion");
    assert_eq!(err_ver.status, 426);

    let err_org = query(
        &mut store,
        &ctx(ORG_B)?,
        PLAN_FACT,
        &json!({"limitId": LIM_1, "periodMonth": "2026-12"}).to_string(),
    )
    .await
    .expect_err("wrong org");
    assert_eq!(err_org.status, 403);

    Ok(())
}
