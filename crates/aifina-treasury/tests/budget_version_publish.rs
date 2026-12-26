//! Versioned budget publication, idempotency, conflict, legacy bypass, and plan-vs-fact tests (B39a).
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, CurrencyCode, Money, OrgId, PartyId, PrefixedUlid,
    ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{DualDbSqlTx, SqlCell, SqlParam, SqlRow, ValidatedPaymentOrder58n};
use aifina_treasury::{
    adapters::sql::treasury_requests::{
        HISTORY, LIMITS, MANAGE, PUBLISH, TreasurySqlHost, command, plan_fact_for_period, query,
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
const DIR_OTHER: &str = "dir_01J00000000000000000000099";
const ART_1: &str = "art_01J00000000000000000000001";
const LIM_1: &str = "lim_01J00000000000000000000001";
const LIM_LEG: &str = "lim_01J00000000000000000000002";
const BRV_1: &str = "brv_01J00000000000000000000001";
const BRV_2: &str = "brv_01J00000000000000000000002";
const BRV_3: &str = "brv_01J00000000000000000000003";
const BOP_1: &str = "bop_01J00000000000000000000001";
const BOP_2: &str = "bop_01J00000000000000000000002";
const BOP_3: &str = "bop_01J00000000000000000000003";
const BOP_4: &str = "bop_01J00000000000000000000004";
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
    attempt_key: String,
    published_at_ms: i64,
}

#[derive(Clone)]
struct OpRow {
    id: String,
    limit_id: String,
    attempt_key: String,
    intent_digest: String,
    operation_kind: String,
    revision_id: Option<String>,
    expected_revision_no: Option<i64>,
    confirmed_revision_no: Option<i64>,
    outcome: String,
    actor_principal_id: String,
    policy_epoch: i64,
    result_jcs: String,
    recorded_at_ms: i64,
}

#[derive(Clone)]
struct LimitRow {
    org_id: String,
    id: String,
    direction_id: String,
    article_id: String,
    period_month: String,
    currency: String,
    limit_minor: i64,
    reserved_minor: i64,
    consumed_minor: i64,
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
struct InMemoryHost {
    limits: BTreeMap<(String, String), LimitRow>,
    revisions: Vec<RevRow>,
    ops: Vec<OpRow>,
    visible_org: String,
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

fn cell(s: impl Into<String>) -> SqlCell {
    SqlCell::Text(s.into())
}

fn opt_cell(s: Option<impl Into<String>>) -> SqlCell {
    match s {
        Some(v) => SqlCell::Text(v.into()),
        None => SqlCell::Text(String::new()),
    }
}

fn row_of(pairs: Vec<(&str, SqlCell)>) -> SqlRow {
    let mut map = BTreeMap::new();
    for (k, v) in pairs {
        if !matches!(&v, SqlCell::Text(s) if s.is_empty()) {
            map.insert(k.to_owned(), v);
        }
    }
    SqlRow(map)
}

impl DualDbSqlTx for InMemoryHost {
    async fn lock_entity(&mut self, _org_id: &str, _key: &str) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn verify_org(&mut self, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        if ctx.org_id.as_str() == self.visible_org {
            Ok(())
        } else {
            Err(
                ProblemDetails::from_code("aifina.authz.access_denied", "org mismatch")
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
            let dir = p_str(&args[1]).unwrap_or_default();
            let art = p_str(&args[2]).unwrap_or_default();
            if org == self.visible_org && dir == DIR_1 && art == ART_1 {
                return Ok(vec![row_of(vec![("id", cell(art))])]);
            }
            return Ok(vec![]);
        }
        if sql
            .starts_with("SELECT intent_digest, outcome, result_jcs FROM trs_budget_operation_log")
        {
            let org = p_str(&args[0]).unwrap_or_default();
            let key = p_str(&args[1]).unwrap_or_default();
            if org != self.visible_org {
                return Ok(vec![]);
            }
            return Ok(self
                .ops
                .iter()
                .filter(|o| o.attempt_key == key)
                .map(|o| {
                    row_of(vec![
                        ("intent_digest", cell(o.intent_digest.clone())),
                        ("outcome", cell(o.outcome.clone())),
                        ("result_jcs", cell(o.result_jcs.clone())),
                    ])
                })
                .collect());
        }
        if sql.starts_with("SELECT id FROM trs_budget_counter") {
            let org = p_str(&args[0]).unwrap_or_default().to_owned();
            let id = p_str(&args[1]).unwrap_or_default().to_owned();
            return Ok(self
                .limits
                .get(&(org, id))
                .filter(|l| l.split_status.is_some())
                .map(|l| row_of(vec![("id", cell(l.id.clone()))]))
                .into_iter()
                .collect());
        }
        if sql.starts_with("SELECT split_status, active_revision_id") {
            let org = p_str(&args[0]).unwrap_or_default().to_owned();
            let id = p_str(&args[1]).unwrap_or_default().to_owned();
            return Ok(self
                .limits
                .get(&(org, id))
                .filter(|l| l.split_status.is_some())
                .map(|l| {
                    row_of(vec![
                        ("split_status", opt_cell(l.split_status.clone())),
                        ("active_revision_id", opt_cell(l.active_revision_id.clone())),
                        (
                            "active_revision_no",
                            opt_cell(l.active_revision_no.map(|n| n.to_string())),
                        ),
                    ])
                })
                .into_iter()
                .collect());
        }
        if sql.contains("FROM trs_bdds_limit l JOIN visible v") {
            let org = p_str(&args[0]).unwrap_or_default().to_owned();
            let id_filter = args.get(3).and_then(p_str).map(str::to_owned);
            return Ok(self
                .limits
                .values()
                .filter(|l| l.org_id == org && id_filter.as_deref().is_none_or(|id| l.id == id))
                .map(|l| {
                    row_of(vec![
                        ("org_id", cell(l.org_id.clone())),
                        ("id", cell(l.id.clone())),
                        ("direction_id", cell(l.direction_id.clone())),
                        ("article_id", cell(l.article_id.clone())),
                        ("period_month", cell(l.period_month.clone())),
                        ("policy", cell(l.policy.clone())),
                        ("currency_code", cell(l.currency.clone())),
                        ("ceiling", cell(l.limit_minor.to_string())),
                        ("reserved", cell(l.reserved_minor.to_string())),
                        ("consumed", cell(l.consumed_minor.to_string())),
                    ])
                })
                .collect());
        }
        if sql.contains("LEFT JOIN trs_budget_counter c ON c.org_id=l.org_id") {
            let org = p_str(&args[0]).unwrap_or_default().to_owned();
            let id = p_str(&args[3]).unwrap_or_default().to_owned();
            return Ok(self
                .limits
                .get(&(org, id))
                .map(|l| {
                    row_of(vec![
                        ("id", cell(l.id.clone())),
                        ("currency_code", cell(l.currency.clone())),
                        ("split_status", opt_cell(l.split_status.clone())),
                        ("active_revision_id", opt_cell(l.active_revision_id.clone())),
                        ("schema_version", cell("1")),
                        (
                            "active_revision_no",
                            opt_cell(l.active_revision_no.map(|n| n.to_string())),
                        ),
                        (
                            "request_reserved_minor",
                            opt_cell(l.request_reserved_minor.map(|n| n.to_string())),
                        ),
                        (
                            "execution_reserved_minor",
                            opt_cell(l.execution_reserved_minor.map(|n| n.to_string())),
                        ),
                        (
                            "executed_minor",
                            opt_cell(l.executed_minor.map(|n| n.to_string())),
                        ),
                        (
                            "legacy_unsplit_reserved_minor",
                            opt_cell(l.legacy_unsplit_reserved_minor.map(|n| n.to_string())),
                        ),
                    ])
                })
                .into_iter()
                .collect());
        }
        if sql.contains("FROM trs_budget_revision r") && sql.contains("AND r.period_month=$5") {
            let org = p_str(&args[0]).unwrap_or_default();
            let id = p_str(&args[3]).unwrap_or_default();
            let month = p_str(&args[4]).unwrap_or_default();
            if org != self.visible_org {
                return Ok(vec![]);
            }
            let latest = self
                .revisions
                .iter()
                .filter(|r| r.limit_id == id && r.period_month == month)
                .max_by_key(|r| r.revision_no);
            return Ok(latest
                .map(|r| {
                    row_of(vec![
                        ("id", cell(r.id.clone())),
                        ("revision_no", cell(r.revision_no.to_string())),
                        ("currency_code", cell(r.currency.clone())),
                        ("plan_limit_minor", cell(r.plan_limit_minor.to_string())),
                        ("author_principal_id", cell(r.author_principal_id.clone())),
                        ("basis_ref", cell(r.basis_ref.clone())),
                    ])
                })
                .into_iter()
                .collect());
        }
        if sql.contains("FROM trs_budget_revision r") {
            let org = p_str(&args[0]).unwrap_or_default();
            let id = p_str(&args[3]).unwrap_or_default();
            if org != self.visible_org {
                return Ok(vec![]);
            }
            let mut revs: Vec<_> = self.revisions.iter().filter(|r| r.limit_id == id).collect();
            revs.sort_by_key(|r| r.revision_no);
            return Ok(revs
                .into_iter()
                .map(|r| {
                    row_of(vec![
                        ("id", cell(r.id.clone())),
                        ("revision_no", cell(r.revision_no.to_string())),
                        ("period_month", cell(r.period_month.clone())),
                        ("period_start_day", cell(r.period_start_day.clone())),
                        ("period_end_day", cell(r.period_end_day.clone())),
                        ("currency_code", cell(r.currency.clone())),
                        ("plan_limit_minor", cell(r.plan_limit_minor.to_string())),
                        (
                            "execution_limit_minor",
                            opt_cell(r.execution_limit_minor.map(|n| n.to_string())),
                        ),
                        ("policy", cell(r.policy.clone())),
                        ("execution_policy", opt_cell(r.execution_policy.clone())),
                        ("author_principal_id", cell(r.author_principal_id.clone())),
                        ("basis_ref", cell(r.basis_ref.clone())),
                        ("policy_epoch", cell(r.policy_epoch.to_string())),
                        ("attempt_key", cell(r.attempt_key.clone())),
                        ("published_at_ms", cell(r.published_at_ms.to_string())),
                    ])
                })
                .collect());
        }
        if sql.contains("FROM trs_budget_operation_log o") {
            let org = p_str(&args[0]).unwrap_or_default();
            let id = p_str(&args[3]).unwrap_or_default();
            if org != self.visible_org {
                return Ok(vec![]);
            }
            return Ok(self
                .ops
                .iter()
                .filter(|o| o.limit_id == id)
                .map(|o| {
                    row_of(vec![
                        ("id", cell(o.id.clone())),
                        ("attempt_key", cell(o.attempt_key.clone())),
                        ("intent_digest", cell(o.intent_digest.clone())),
                        ("operation_kind", cell(o.operation_kind.clone())),
                        ("revision_id", opt_cell(o.revision_id.clone())),
                        (
                            "expected_revision_no",
                            opt_cell(o.expected_revision_no.map(|n| n.to_string())),
                        ),
                        (
                            "confirmed_revision_no",
                            opt_cell(o.confirmed_revision_no.map(|n| n.to_string())),
                        ),
                        ("outcome", cell(o.outcome.clone())),
                        ("request_id", SqlCell::Text(String::new())),
                        ("actor_principal_id", cell(o.actor_principal_id.clone())),
                        ("policy_epoch", cell(o.policy_epoch.to_string())),
                        ("recorded_at_ms", cell(o.recorded_at_ms.to_string())),
                    ])
                })
                .collect());
        }
        Err(ProblemDetails::from_code("test.unexpected_sql", sql).with_status(500))
    }

    async fn execute(&mut self, sql: &str, args: Vec<SqlParam>) -> Result<u64, ProblemDetails> {
        if sql.starts_with("INSERT INTO trs_bdds_limit") {
            let key = (
                p_str(&args[0]).unwrap_or_default().to_owned(),
                p_str(&args[1]).unwrap_or_default().to_owned(),
            );
            if self.limits.contains_key(&key) {
                return Ok(0);
            }
            self.limits.insert(
                key.clone(),
                LimitRow {
                    org_id: key.0,
                    id: key.1,
                    direction_id: String::new(),
                    article_id: String::new(),
                    period_month: String::new(),
                    currency: p_str(&args[2]).unwrap_or_default().to_owned(),
                    limit_minor: p_i64(&args[3]).unwrap_or_default(),
                    reserved_minor: 0,
                    consumed_minor: 0,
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
            let key = (
                p_str(&args[0]).unwrap_or_default().to_owned(),
                p_str(&args[1]).unwrap_or_default().to_owned(),
            );
            let row = self.limits.get_mut(&key).ok_or_else(|| {
                ProblemDetails::from_code("test.missing_limit", "scope parent").with_status(500)
            })?;
            row.direction_id = p_str(&args[2]).unwrap_or_default().to_owned();
            row.article_id = p_str(&args[3]).unwrap_or_default().to_owned();
            row.period_month = p_str(&args[4]).unwrap_or_default().to_owned();
            return Ok(1);
        }
        if sql.starts_with("INSERT INTO trs_budget_counter") {
            let key = (
                p_str(&args[1]).unwrap_or_default().to_owned(),
                p_str(&args[0]).unwrap_or_default().to_owned(),
            );
            let row = self.limits.get_mut(&key).ok_or_else(|| {
                ProblemDetails::from_code("test.missing_limit", "counter parent").with_status(500)
            })?;
            if sql.contains("'UNSPLIT_LEGACY_HOLD'") {
                row.split_status = Some("UNSPLIT_LEGACY_HOLD".into());
                row.legacy_unsplit_reserved_minor = p_i64(&args[3]);
            } else {
                row.split_status = Some("VERIFIED".into());
                row.request_reserved_minor = Some(0);
                row.execution_reserved_minor = Some(0);
                row.executed_minor = Some(0);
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
                attempt_key: p_str(&args[15]).unwrap_or_default().to_owned(),
                published_at_ms: p_i64(&args[17]).unwrap_or_default(),
            });
            return Ok(1);
        }
        if sql.starts_with("UPDATE trs_budget_counter") {
            let key = (
                p_str(&args[0]).unwrap_or_default().to_owned(),
                p_str(&args[1]).unwrap_or_default().to_owned(),
            );
            let row = self.limits.get_mut(&key).ok_or_else(|| {
                ProblemDetails::from_code("test.missing_limit", "counter update").with_status(500)
            })?;
            row.active_revision_id = p_str(&args[2]).map(str::to_owned);
            row.active_revision_no = p_i64(&args[3]);
            return Ok(1);
        }
        if sql.starts_with("UPDATE trs_bdds_limit") {
            let key = (
                p_str(&args[0]).unwrap_or_default().to_owned(),
                p_str(&args[1]).unwrap_or_default().to_owned(),
            );
            let row = self.limits.get_mut(&key).ok_or_else(|| {
                ProblemDetails::from_code("test.missing_limit", "limit update").with_status(500)
            })?;
            row.limit_minor = p_i64(&args[2]).unwrap_or_default();
            row.policy = p_str(&args[3]).unwrap_or_default().to_owned();
            return Ok(1);
        }
        if sql.starts_with("INSERT INTO trs_budget_operation_log") {
            self.ops.push(OpRow {
                id: p_str(&args[0]).unwrap_or_default().to_owned(),
                limit_id: p_str(&args[2]).unwrap_or_default().to_owned(),
                attempt_key: p_str(&args[3]).unwrap_or_default().to_owned(),
                intent_digest: p_str(&args[4]).unwrap_or_default().to_owned(),
                operation_kind: "PUBLISH_REVISION".into(),
                revision_id: p_str(&args[5]).map(str::to_owned),
                expected_revision_no: p_i64(&args[6]),
                confirmed_revision_no: p_i64(&args[7]),
                outcome: "APPLIED".into(),
                actor_principal_id: p_str(&args[8]).unwrap_or_default().to_owned(),
                policy_epoch: p_i64(&args[9]).unwrap_or_default(),
                result_jcs: p_str(&args[10]).unwrap_or_default().to_owned(),
                recorded_at_ms: p_i64(&args[11]).unwrap_or_default(),
            });
            return Ok(1);
        }
        Err(ProblemDetails::from_code("test.unexpected_exec", sql).with_status(500))
    }
}

impl TreasurySqlHost for InMemoryHost {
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

fn ctx() -> Check<TenantCtx> {
    let org: OrgId = ORG_A.parse()?;
    let actor: ActorId = USR_1.parse()?;
    Ok(TenantCtx {
        tenant_id: TenantId::from_parts(1, 0, 1),
        org_id: org,
        actor_id: actor,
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

fn money(minor: i64, currency: CurrencyCode) -> Value {
    json!({"minor": minor.to_string(), "currency": currency.as_str()})
}

#[tokio::test]
async fn z133_z155_versioned_publish_replay_conflict_and_bypass_block() -> Check {
    let mut host = InMemoryHost {
        visible_org: ORG_A.into(),
        ..Default::default()
    };
    let c = ctx()?;
    let lim_id: PrefixedUlid = LIM_1.parse()?;

    // Before first publication there is no plan.
    let before = plan_fact_for_period(
        &mut host,
        &c,
        &lim_id,
        "2026-12",
        Some(Money::new(6_000_000, CurrencyCode::RUB)?),
    )
    .await?;
    assert!(before["plan"].is_null());
    assert!(before["factMinusPlan"].is_null());

    // Publish December v1: plan 10_000_000, SIGNAL (omit policyEpoch -> server records ctx.policy_epoch=7).
    let v1_body = json!({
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
        "schemaVersion": 1
    })
    .to_string();
    let v1: Value = serde_json::from_str(&command(&mut host, &c, PUBLISH, &v1_body, 1000).await?)?;
    assert_eq!(v1["revisionNo"], 1);
    assert_eq!(v1["effects"], 1);
    assert_eq!(v1["idempotencyReplayed"], false);
    assert_eq!(v1["policyEpoch"], 7);
    assert_eq!(host.revisions[0].policy_epoch, 7);
    assert_eq!(host.ops[0].policy_epoch, 7);

    // B39A-02: Mismatched client policyEpoch must be rejected with 409 and 0 extra effects.
    let stale_epoch_body = json!({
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
        "basisRef": "stale-epoch",
        "expectedRevisionNo": 1,
        "attemptKey": "attempt-stale-ep",
        "schemaVersion": 1,
        "policyEpoch": 6
    })
    .to_string();
    let err_ep = command(&mut host, &c, PUBLISH, &stale_epoch_body, 1500)
        .await
        .expect_err("mismatched policyEpoch must fail");
    assert_eq!(err_ep.status, 409);
    assert!(err_ep.code.contains("policy_epoch_stale"));
    assert_eq!(host.revisions.len(), 1);
    assert_eq!(host.ops.len(), 1);

    // B39A-03: Narrowed visible_direction_ids blocks BOTH creation and replay of existing attemptKey.
    let mut narrow_ctx = c.clone();
    narrow_ctx.visible_direction_ids = DIR_OTHER.into();
    let err_dir_replay = command(&mut host, &narrow_ctx, PUBLISH, &v1_body, 1600)
        .await
        .expect_err("restricted direction cannot replay v1 receipt");
    assert_eq!(err_dir_replay.status, 403);
    let err_dir_create = command(
        &mut host,
        &narrow_ctx,
        PUBLISH,
        &stale_epoch_body.replace("\"policyEpoch\":6", "\"policyEpoch\":7"),
        1650,
    )
    .await
    .expect_err("restricted direction cannot publish v2");
    assert_eq!(err_dir_create.status, 403);
    assert_eq!(host.revisions.len(), 1);
    assert_eq!(host.ops.len(), 1);

    // Publish January v2: plan 12_000_000, BLOCKING_ESCALATE, executionLimit 8_000_000.
    let v2_body = json!({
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
    .to_string();
    let v2: Value = serde_json::from_str(&command(&mut host, &c, PUBLISH, &v2_body, 2000).await?)?;
    assert_eq!(v2["revisionNo"], 2);
    assert_eq!(v2["previousRevisionNo"], 1);
    assert_eq!(host.revisions.len(), 2);

    // B39A-01: Publishing January v2 must NOT overwrite December's legacy projection row in trs_bdds_limit.
    let limits_after_v2: Value = serde_json::from_str(&query(&mut host, &c, LIMITS, "{}").await?)?;
    let dec_row = limits_after_v2
        .as_array()
        .and_then(|arr| arr.iter().find(|r| r["id"] == LIM_1))
        .expect("december row present in LIMITS");
    assert_eq!(dec_row["periodMonth"], "2026-12");
    assert_eq!(dec_row["limit"]["minor"], "10000000");
    assert_eq!(dec_row["policy"], "SIGNAL");

    // Replay same attemptKey with same body -> exact same revision, zero extra effects.
    let replayed: Value =
        serde_json::from_str(&command(&mut host, &c, PUBLISH, &v2_body, 2500).await?)?;
    assert_eq!(replayed["revisionId"], BRV_2);
    assert_eq!(replayed["revisionNo"], 2);
    assert_eq!(replayed["idempotencyReplayed"], true);
    assert_eq!(host.revisions.len(), 2);
    assert_eq!(host.ops.len(), 2);

    // Same attemptKey with altered body -> 409 payload mismatch.
    let mut tampered: Value = serde_json::from_str(&v2_body)?;
    tampered["limit"] = money(99_000_000, CurrencyCode::RUB);
    let err_tamper = command(&mut host, &c, PUBLISH, &tampered.to_string(), 2600)
        .await
        .expect_err("payload mismatch");
    assert_eq!(err_tamper.status, 409);
    assert!(err_tamper.code.contains("payload_mismatch"));

    // Concurrent competitor with stale expectedRevisionNo=1 -> 409 with accepted revision v2.
    let stale_body = json!({
        "id": LIM_1,
        "revisionId": BRV_3,
        "operationId": BOP_3,
        "directionId": DIR_1,
        "articleId": ART_1,
        "periodMonth": "2027-01",
        "periodStartDay": "2027-01-01",
        "periodEndDay": "2027-02-01",
        "limit": money(13_000_000, CurrencyCode::RUB),
        "policy": "SIGNAL",
        "basisRef": "competing-jan",
        "expectedRevisionNo": 1,
        "attemptKey": "attempt-jan-compete",
        "schemaVersion": 1,
        "policyEpoch": 7
    })
    .to_string();
    let err_conflict = command(&mut host, &c, PUBLISH, &stale_body, 2700)
        .await
        .expect_err("stale revision conflict");
    assert_eq!(err_conflict.status, 409);
    assert!(err_conflict.code.contains("budget_revision_conflict"));
    let detail: Value = serde_json::from_str(&err_conflict.detail)?;
    assert_eq!(detail["confirmedRevisionNo"], 2);
    assert_eq!(detail["activeRevisionId"], BRV_2);
    assert_eq!(detail["attemptKey"], "attempt-jan-compete");
    assert_eq!(detail["effects"], 0);
    assert_eq!(host.revisions.len(), 2);

    // Direct legacy MANAGE overwrite on existing line must NOT bypass versioning.
    let legacy_upd = json!({
        "id": LIM_1,
        "directionId": DIR_1,
        "articleId": ART_1,
        "periodMonth": "2026-12",
        "limit": money(1, CurrencyCode::RUB),
        "policy": "SIGNAL"
    })
    .to_string();
    let err_bypass = command(&mut host, &c, MANAGE, &legacy_upd, 2800)
        .await
        .expect_err("legacy overwrite blocked");
    assert_eq!(err_bypass.status, 409);
    assert!(err_bypass.code.contains("budget_version_required"));

    // Z155: unsupported schemaVersion -> 426 Upgrade Required, zero writes.
    let bad_ver = json!({
        "id": LIM_1,
        "revisionId": BRV_3,
        "operationId": BOP_4,
        "directionId": DIR_1,
        "articleId": ART_1,
        "periodMonth": "2027-02",
        "periodStartDay": "2027-02-01",
        "periodEndDay": "2027-03-01",
        "limit": money(10_000_000, CurrencyCode::RUB),
        "policy": "SIGNAL",
        "basisRef": "future-client",
        "expectedRevisionNo": 2,
        "attemptKey": "attempt-bad-ver",
        "schemaVersion": 2
    })
    .to_string();
    let err_ver = command(&mut host, &c, PUBLISH, &bad_ver, 2900)
        .await
        .expect_err("unsupported schemaVersion");
    assert_eq!(err_ver.status, 426);
    assert!(err_ver.code.contains("unsupported_schema_version"));

    // Read full history with December fact 6_000_000 -> December plan 10M, fact-plan -4M; January 12M visible.
    let hist: Value = serde_json::from_str(
        &query(
            &mut host,
            &c,
            HISTORY,
            &json!({
                "limitId": LIM_1,
                "schemaVersion": 1,
                "periodMonth": "2026-12",
                "confirmedFact": money(6_000_000, CurrencyCode::RUB)
            })
            .to_string(),
        )
        .await?,
    )?;
    assert_eq!(hist["activeRevisionNo"], 2);
    assert_eq!(hist["revisions"].as_array().map(Vec::len), Some(2));
    assert_eq!(hist["revisions"][0]["basisRef"], "dec-plan-v1");
    assert_eq!(hist["revisions"][0]["authorPrincipalId"], USR_1);
    assert_eq!(hist["revisions"][1]["basisRef"], "jan-plan-v2");
    assert_eq!(hist["planFact"]["plan"]["minor"], "10000000");
    assert_eq!(hist["planFact"]["factMinusPlan"]["minor"], "-4000000");
    assert_eq!(hist["counters"]["requestReserved"]["minor"], "0");

    // B39A-04 / Z155: Switch ORG_A -> ORG_B -> ORG_A; ORG_B cannot see or mutate ORG_A, return restores read/replay.
    let mut org_b_ctx = c.clone();
    org_b_ctx.org_id = ORG_B.parse()?;
    let err_org_b_read = query(
        &mut host,
        &org_b_ctx,
        HISTORY,
        &json!({ "limitId": LIM_1, "schemaVersion": 1 }).to_string(),
    )
    .await
    .expect_err("ORG_B must not read ORG_A history");
    assert_eq!(err_org_b_read.status, 403);
    let err_org_b_replay = command(&mut host, &org_b_ctx, PUBLISH, &v2_body, 2950)
        .await
        .expect_err("ORG_B must not replay ORG_A publish");
    assert!(matches!(err_org_b_replay.status, 403 | 404));
    let hist_returned: Value = serde_json::from_str(
        &query(
            &mut host,
            &c,
            HISTORY,
            &json!({ "limitId": LIM_1, "schemaVersion": 1 }).to_string(),
        )
        .await?,
    )?;
    assert_eq!(hist_returned["activeRevisionNo"], 2);
    assert_eq!(hist_returned["revisions"].as_array().map(Vec::len), Some(2));
    let replay_returned: Value =
        serde_json::from_str(&command(&mut host, &c, PUBLISH, &v2_body, 2960).await?)?;
    assert_eq!(replay_returned["revisionId"], BRV_2);
    assert_eq!(replay_returned["idempotencyReplayed"], true);
    assert_eq!(host.revisions.len(), 2);
    assert_eq!(host.ops.len(), 2);

    // Pre-0018 line with open reserved_minor=9_000_000 is blocked as UNSPLIT_LEGACY_HOLD.
    host.limits.insert(
        (ORG_A.into(), LIM_LEG.into()),
        LimitRow {
            org_id: ORG_A.into(),
            id: LIM_LEG.into(),
            direction_id: DIR_1.into(),
            article_id: ART_1.into(),
            period_month: "2026-12".into(),
            currency: "RUB".into(),
            limit_minor: 10_000_000,
            reserved_minor: 9_000_000,
            consumed_minor: 0,
            policy: "BLOCKING_ESCALATE".into(),
            split_status: None,
            active_revision_id: None,
            active_revision_no: None,
            request_reserved_minor: None,
            execution_reserved_minor: None,
            executed_minor: None,
            legacy_unsplit_reserved_minor: None,
        },
    );
    let hold_body = json!({
        "id": LIM_LEG,
        "revisionId": BRV_3,
        "operationId": BOP_4,
        "directionId": DIR_1,
        "articleId": ART_1,
        "periodMonth": "2026-12",
        "periodStartDay": "2026-12-01",
        "periodEndDay": "2027-01-01",
        "limit": money(11_000_000, CurrencyCode::RUB),
        "policy": "BLOCKING_ESCALATE",
        "basisRef": "try-over-unsplit",
        "expectedRevisionNo": null,
        "attemptKey": "attempt-unsplit-hold",
        "schemaVersion": 1
    })
    .to_string();
    let err_hold = command(&mut host, &c, PUBLISH, &hold_body, 3000)
        .await
        .expect_err("unsplit hold must block publish");
    assert_eq!(err_hold.status, 409);
    assert!(err_hold.code.contains("budget_unsplit_legacy_hold"));

    Ok(())
}
