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
const ACC_1: &str = "acc_01J00000000000000000000001";
const REQ_1: &str = "pay_01J00000000000000000000001";
const TX_1: &str = "btx_01J00000000000000000000001";
const TX_2: &str = "btx_01J00000000000000000000002";
const BDB_DEC: &str = "bdb_01J00000000000000000000001";
const BDB_MAR: &str = "bdb_01J00000000000000000000002";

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

#[derive(Clone)]
struct ReqRow {
    id: String,
    limit_id: String,
    payer_account_id: String,
    currency: String,
    settled_rows_jcs: String,
}

#[derive(Clone)]
struct StmtTxRow {
    id: String,
    account_id: String,
    booking_date: String,
    currency: String,
    amount_minor: i64,
    is_credit: bool,
    status: String,
}

#[derive(Clone)]
struct DailyBalRow {
    id: String,
    account_id: String,
    balance_date: String,
    currency: String,
    status: String,
    opening_minor: i64,
    closing_minor: i64,
    gl_closing_minor: i64,
    movement_variance_minor: i64,
    variance_minor: i64,
}

#[derive(Default)]
struct Store {
    org_id: String,
    limits: BTreeMap<String, LimitRow>,
    revisions: Vec<RevRow>,
    ops: BTreeMap<String, (String, String)>,
    requests: Vec<ReqRow>,
    statement_txs: Vec<StmtTxRow>,
    daily_balances: Vec<DailyBalRow>,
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
        if sql.contains("FROM trs_payment_request p") && sql.contains("p.settled_rows_jcs") {
            let org = p_str(&args[0]).unwrap_or_default();
            let id = p_str(&args[3]).unwrap_or_default();
            if org != self.org_id {
                return Ok(vec![]);
            }
            return Ok(self
                .requests
                .iter()
                .filter(|r| r.limit_id == id)
                .map(|r| {
                    row_of(vec![
                        ("id", Some(r.id.clone())),
                        ("payer_account_id", Some(r.payer_account_id.clone())),
                        ("currency_code", Some(r.currency.clone())),
                        ("settled_rows_jcs", Some(r.settled_rows_jcs.clone())),
                    ])
                })
                .collect());
        }
        if sql.contains("FROM bnk_statement_tx") {
            let org = p_str(&args[0]).unwrap_or_default();
            if org != self.org_id {
                return Ok(vec![]);
            }
            let ids: Vec<&str> = args[1..].iter().filter_map(p_str).collect();
            return Ok(self
                .statement_txs
                .iter()
                .filter(|t| ids.contains(&t.id.as_str()))
                .map(|t| {
                    row_of(vec![
                        ("id", Some(t.id.clone())),
                        ("account_id", Some(t.account_id.clone())),
                        ("booking_date", Some(t.booking_date.clone())),
                        ("currency_code", Some(t.currency.clone())),
                        ("amount_minor", Some(t.amount_minor.to_string())),
                        (
                            "is_credit",
                            Some(if t.is_credit { "1" } else { "0" }.into()),
                        ),
                        ("status", Some(t.status.clone())),
                    ])
                })
                .collect());
        }
        if sql.contains("FROM bnk_daily_balance") {
            let org = p_str(&args[0]).unwrap_or_default();
            let start = p_str(&args[1]).unwrap_or_default();
            let end = p_str(&args[2]).unwrap_or_default();
            if org != self.org_id {
                return Ok(vec![]);
            }
            let by_ccy = sql.contains("AND currency_code=$4");
            let upper_idx = if by_ccy { 4 } else { 3 };
            let has_upper = sql.contains("AND balance_date <=");
            let upper = has_upper.then(|| p_str(&args[upper_idx])).flatten();
            let acct_start = if has_upper { 4 } else { 3 };
            let accts: Vec<&str> = if by_ccy {
                vec![]
            } else {
                args[acct_start..].iter().filter_map(p_str).collect()
            };
            let ccy_filter = by_ccy.then(|| p_str(&args[3])).flatten();
            return Ok(self
                .daily_balances
                .iter()
                .filter(|b| b.balance_date.as_str() >= start && b.balance_date.as_str() < end)
                .filter(|b| upper.is_none_or(|u| b.balance_date.as_str() <= u))
                .filter(|b| {
                    if by_ccy {
                        ccy_filter.is_none_or(|cc| b.currency == cc)
                    } else {
                        accts.contains(&b.account_id.as_str())
                    }
                })
                .map(|b| {
                    row_of(vec![
                        ("id", Some(b.id.clone())),
                        ("account_id", Some(b.account_id.clone())),
                        ("balance_date", Some(b.balance_date.clone())),
                        ("currency_code", Some(b.currency.clone())),
                        ("status", Some(b.status.clone())),
                        ("opening_minor", Some(b.opening_minor.to_string())),
                        ("closing_minor", Some(b.closing_minor.to_string())),
                        ("gl_closing_minor", Some(b.gl_closing_minor.to_string())),
                        (
                            "movement_variance_minor",
                            Some(b.movement_variance_minor.to_string()),
                        ),
                        ("variance_minor", Some(b.variance_minor.to_string())),
                    ])
                })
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

    // Populate DB-backed settled request, confirmed bank debits, and B28 daily balance.
    store.requests.push(ReqRow {
        id: REQ_1.into(),
        limit_id: LIM_1.into(),
        payer_account_id: ACC_1.into(),
        currency: "RUB".into(),
        settled_rows_jcs: json!({
            TX_1: money(4_000_000, CurrencyCode::RUB),
            TX_2: money(2_000_000, CurrencyCode::RUB),
        })
        .to_string(),
    });
    store.statement_txs.push(StmtTxRow {
        id: TX_1.into(),
        account_id: ACC_1.into(),
        booking_date: "2026-12-31".into(),
        currency: "RUB".into(),
        amount_minor: 4_000_000,
        is_credit: false,
        status: "POSTED_SETTLED".into(),
    });
    store.statement_txs.push(StmtTxRow {
        id: TX_2.into(),
        account_id: ACC_1.into(),
        booking_date: "2026-12-31".into(),
        currency: "RUB".into(),
        amount_minor: 2_000_000,
        is_credit: false,
        status: "POSTED_SETTLED".into(),
    });
    store.daily_balances.push(DailyBalRow {
        id: BDB_DEC.into(),
        account_id: ACC_1.into(),
        balance_date: "2026-12-31".into(),
        currency: "RUB".into(),
        status: "RECONCILED".into(),
        opening_minor: 10_000_000,
        closing_minor: 4_000_000,
        gl_closing_minor: 4_000_000,
        movement_variance_minor: 0,
        variance_minor: 0,
    });

    // 1. Before midnight -> selects December v1, DB fact 6M, variance -4M.
    let dec_filter = json!({
        "limitId": LIM_1,
        "schemaVersion": 1,
        "asOfEpochMs": before_midnight_ms,
        "orgTzOffsetMinutes": 180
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
    assert_eq!(dec["factEvidenceRefs"], json!([TX_1, TX_2]));
    assert!(
        dec["factSnapshotId"]
            .as_str()
            .is_some_and(|s| s.starts_with("snp_b28_"))
    );

    // 2. After midnight without explicit periodMonth -> January v2 (12M), incomplete recon.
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
    assert_eq!(jan["factStatus"], "incomplete_reconciliation");
    assert!(jan["factMinusPlan"].is_null());

    // 3. Re-selecting v1 after midnight on the same DB snapshot yields identical evidence & -4M.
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
                "orgTzOffsetMinutes": 180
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
    assert_eq!(v1_replay["factSnapshotId"], dec["factSnapshotId"]);

    // 4. Empty plan vs confirmed zero (reconciled B28 day, 0 debits) vs incomplete reconciliation.
    store.daily_balances.push(DailyBalRow {
        id: BDB_MAR.into(),
        account_id: ACC_1.into(),
        balance_date: "2027-03-31".into(),
        currency: "RUB".into(),
        status: "RECONCILED".into(),
        opening_minor: 4_000_000,
        closing_minor: 4_000_000,
        gl_closing_minor: 4_000_000,
        movement_variance_minor: 0,
        variance_minor: 0,
    });
    let empty_plan: Value = serde_json::from_str(
        &query(
            &mut store,
            &c,
            PLAN_FACT,
            &json!({
                "limitId": LIM_1,
                "periodMonth": "2027-03"
            })
            .to_string(),
        )
        .await?,
    )?;
    assert_eq!(empty_plan["planStatus"], "no_plan");
    assert!(empty_plan["plan"].is_null());
    assert!(empty_plan["factMinusPlan"].is_null());
    assert_eq!(empty_plan["factStatus"], "confirmed_zero");

    // Remove December debits temporarily -> confirmed zero against published Dec v1 (10M).
    let saved_reqs = std::mem::take(&mut store.requests);
    let zero_vs_plan: Value = serde_json::from_str(
        &query(
            &mut store,
            &c,
            PLAN_FACT,
            &json!({
                "limitId": LIM_1,
                "periodMonth": "2026-12"
            })
            .to_string(),
        )
        .await?,
    )?;
    assert_eq!(zero_vs_plan["factStatus"], "confirmed_zero");
    assert_eq!(zero_vs_plan["factMinusPlan"]["minor"], "-10000000");
    store.requests = saved_reqs;

    // GAP_DETECTED in B28 withdraws completeness and suppresses variance.
    store.daily_balances[0].status = "GAP_DETECTED".into();
    store.daily_balances[0].variance_minor = 100;
    let incomplete: Value = serde_json::from_str(
        &query(
            &mut store,
            &c,
            PLAN_FACT,
            &json!({
                "limitId": LIM_1,
                "periodMonth": "2026-12"
            })
            .to_string(),
        )
        .await?,
    )?;
    assert_eq!(incomplete["factStatus"], "incomplete_reconciliation");
    assert!(incomplete["fact"].is_null());
    assert!(incomplete["factMinusPlan"].is_null());
    assert!(incomplete["varianceSign"].is_null());
    store.daily_balances[0].status = "RECONCILED".into();
    store.daily_balances[0].variance_minor = 0;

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

    // 6. Negative guards: period mismatch, spoofed client fact, currency mismatch, version, wrong org.
    let err_period = query(
        &mut store,
        &c,
        PLAN_FACT,
        &json!({"limitId": LIM_1, "periodMonth": "2026-12", "revisionNo": 2}).to_string(),
    )
    .await
    .expect_err("period mismatch");
    assert_eq!(err_period.status, 422);

    let err_spoof = query(
        &mut store,
        &c,
        PLAN_FACT,
        &json!({
            "limitId": LIM_1,
            "periodMonth": "2026-12",
            "confirmedFact": money(100, CurrencyCode::RUB),
            "reconciliationComplete": true
        })
        .to_string(),
    )
    .await
    .expect_err("spoofed client fact");
    assert_eq!(err_spoof.status, 422);

    store.statement_txs[0].currency = "USD".into();
    let err_fx = query(
        &mut store,
        &c,
        PLAN_FACT,
        &json!({
            "limitId": LIM_1,
            "periodMonth": "2026-12"
        })
        .to_string(),
    )
    .await
    .expect_err("currency mismatch");
    assert_eq!(err_fx.status, 422);
    store.statement_txs[0].currency = "RUB".into();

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
