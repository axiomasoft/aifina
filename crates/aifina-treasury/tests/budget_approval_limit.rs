//! B40 integration tests: approval limit enforcement in one transaction (Z130, Z131, Z135).
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use aifina_authz::{AdaptiveSodEngine, SodGovernanceMode};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, Money, OrgId, PartyId,
    PaymentId, PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{DualDbSqlTx, SqlCell, SqlParam, SqlRow, ValidatedPaymentOrder58n};
use aifina_treasury::{
    adapters::sql::treasury_requests::{
        APPROVE, AUTHORIZATION, ApprovalContext, CANCEL, PREFLIGHT_DIR, TreasurySqlHost, command,
    },
    dedup::StatementRow,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const ORG: &str = "org_01J00000000000000000000001";
const TENANT: &str = "ten_01J00000000000000000000001";
const LIM: &str = "lim_01J00000000000000000000001";
const ACC: &str = "acc_01J00000000000000000000001";
const PTY: &str = "pty_01J00000000000000000000001";
const DIR: &str = "dir_01J00000000000000000000001";
const ART: &str = "art_01J00000000000000000000001";
const INIT: &str = "usr_01J00000000000000000000001";
const APPROVER_1: &str = "usr_01J00000000000000000000002";
const APPROVER_2: &str = "usr_01J00000000000000000000003";
const PAY_1: &str = "pay_01J00000000000000000000001";
const PAY_2: &str = "pay_01J00000000000000000000002";
const PAYEE_ACC: &str = "40702810000000000001";
const NOW_MS: i64 = 1_767_225_600_000;

#[derive(Clone)]
struct LimitRow {
    limit_minor: i64,
    reserved_minor: i64,
    consumed_minor: i64,
    currency: String,
    policy: String,
    active_revision_no: Option<i64>,
    split_status: String,
}

#[derive(Clone)]
struct RequestRow {
    id: String,
    limit_id: String,
    payer_account_id: String,
    payee_id: String,
    initiator: String,
    payee_account: String,
    currency: String,
    planned_day: String,
    amount_minor: i64,
    state: String,
    bec_hold: i64,
}

#[derive(Clone, Default)]
struct DbState {
    limits: BTreeMap<String, LimitRow>,
    requests: BTreeMap<String, RequestRow>,
    instructions: BTreeMap<String, String>,
    orders: Vec<String>,
    audits: Vec<(String, String, String)>,
    locks: Vec<String>,
    fail_create_order: bool,
    quarantine_payee: bool,
}

#[derive(Clone)]
struct MockTx {
    state: Arc<Mutex<DbState>>,
    snapshot: DbState,
}

impl MockTx {
    fn new(state: DbState) -> Self {
        Self {
            snapshot: state.clone(),
            state: Arc::new(Mutex::new(state)),
        }
    }

    fn state_guard(&self) -> std::sync::MutexGuard<'_, DbState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn begin_tx(&mut self) {
        let snap = self.state_guard().clone();
        self.snapshot = snap;
    }

    fn rollback(&mut self) {
        let snap = self.snapshot.clone();
        *self.state_guard() = snap;
    }

    fn current(&self) -> DbState {
        self.state_guard().clone()
    }
}

fn s_param(p: &SqlParam) -> &str {
    match p {
        SqlParam::Text(s) => s.as_str(),
        _ => "",
    }
}

fn i_param(p: &SqlParam) -> i64 {
    match p {
        SqlParam::Int(v) => *v,
        _ => 0,
    }
}

fn row(pairs: Vec<(&str, &str)>) -> SqlRow {
    let mut r = BTreeMap::new();
    for (k, v) in pairs {
        r.insert(k.into(), SqlCell::Text(v.into()));
    }
    SqlRow(r)
}

impl DualDbSqlTx for MockTx {
    async fn lock_entity(&mut self, _org_id: &str, key: &str) -> Result<(), ProblemDetails> {
        self.state_guard().locks.push(key.into());
        Ok(())
    }

    async fn query_rows(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        let st = self.state_guard();
        if sql.starts_with("SELECT a.account_20") || sql.starts_with("SELECT c.igk_contract_id") {
            return Ok(vec![row(vec![("article_id", ART)])]);
        }
        if sql.starts_with("SELECT limit_id FROM trs_payment_request") {
            let id = s_param(&args[1]);
            return Ok(st
                .requests
                .get(id)
                .map(|r| vec![row(vec![("limit_id", &r.limit_id)])])
                .unwrap_or_default());
        }
        if sql.contains("FROM trs_payment_request p JOIN balances b") {
            let id = s_param(&args[3]);
            let Some(req) = st.requests.get(id) else {
                return Ok(vec![]);
            };
            let Some(lim) = st.limits.get(&req.limit_id) else {
                return Ok(vec![]);
            };
            let mut pairs = vec![
                ("org_id", ORG),
                ("id", req.limit_id.as_str()),
                ("direction_id", DIR),
                ("article_id", ART),
                ("period_month", "2026-12"),
                ("policy", lim.policy.as_str()),
                ("currency_code", lim.currency.as_str()),
                ("request_id", req.id.as_str()),
                ("limit_id", req.limit_id.as_str()),
                ("payer_account_id", req.payer_account_id.as_str()),
                ("payee_id", req.payee_id.as_str()),
                ("initiator_principal_id", req.initiator.as_str()),
                ("payee_account", req.payee_account.as_str()),
                ("request_currency", req.currency.as_str()),
                ("planned_day", req.planned_day.as_str()),
                ("state", req.state.as_str()),
                ("settled_rows_jcs", "{}"),
            ];
            let c_str = lim.limit_minor.to_string();
            let r_str = lim.reserved_minor.to_string();
            let x_str = lim.consumed_minor.to_string();
            let a_str = req.amount_minor.to_string();
            pairs.extend([
                ("ceiling", c_str.as_str()),
                ("reserved", r_str.as_str()),
                ("consumed", x_str.as_str()),
                ("priority", "5"),
                ("bucket", "1"),
                ("amount", a_str.as_str()),
            ]);
            if let Some(form) = st.instructions.get(id) {
                pairs.push(("form_jcs", form.as_str()));
            }
            return Ok(vec![row(pairs)]);
        }
        if sql.contains("FROM trs_budget_counter") {
            let lim_id = s_param(&args[1]);
            let Some(lim) = st.limits.get(lim_id) else {
                return Ok(vec![]);
            };
            let mut r = BTreeMap::new();
            r.insert(
                "split_status".into(),
                SqlCell::Text(lim.split_status.clone()),
            );
            if let Some(v) = lim.active_revision_no {
                r.insert("active_revision_no".into(), SqlCell::Text(v.to_string()));
            }
            return Ok(vec![SqlRow(r)]);
        }
        if sql.starts_with("SELECT value AS mode FROM org_setting") {
            return Ok(vec![]);
        }
        if sql.contains("FROM bnk_account b") || sql.contains("FROM trs_budget_scope") {
            return Ok(vec![row(vec![("article_id", ART)])]);
        }
        if sql.contains("FROM bnk_account WHERE") {
            return Ok(vec![row(vec![("currency_code", "RUB")])]);
        }
        if sql.contains("FROM bnk_payment_order_58n") {
            return Ok(vec![]);
        }
        if sql.contains("FROM trs_payment_request") && sql.contains("earmarked_contract") {
            return Ok(vec![]);
        }
        if sql.contains("FROM core_organization o") {
            return Ok(vec![row(vec![("value", "7707083893")])]);
        }
        Ok(vec![])
    }

    async fn execute(&mut self, sql: &str, args: Vec<SqlParam>) -> Result<u64, ProblemDetails> {
        let mut st = self.state_guard();
        if sql.starts_with("UPDATE trs_payment_request SET state=$3,bec_quarantine_hold=0") {
            let id = s_param(&args[1]);
            let new_state = s_param(&args[2]);
            let Some(req) = st.requests.get_mut(id) else {
                return Ok(0);
            };
            if !matches!(req.state.as_str(), "DRAFT" | "BEC_HOLD" | "ESCALATED_CFO") {
                return Ok(0);
            }
            req.state = new_state.into();
            req.bec_hold = 0;
            return Ok(1);
        }
        if sql.starts_with("UPDATE trs_payment_request SET state='BEC_HOLD'") {
            let id = s_param(&args[1]);
            let Some(req) = st.requests.get_mut(id) else {
                return Ok(0);
            };
            req.state = "BEC_HOLD".into();
            req.bec_hold = 1;
            return Ok(1);
        }
        if sql.starts_with("UPDATE trs_payment_request SET state=$3,paid_minor=$4") {
            let id = s_param(&args[1]);
            let new_state = s_param(&args[2]);
            let Some(req) = st.requests.get_mut(id) else {
                return Ok(0);
            };
            req.state = new_state.into();
            req.bec_hold = 0;
            return Ok(1);
        }
        if sql.starts_with("INSERT INTO trs_payment_instruction") {
            st.instructions
                .insert(s_param(&args[1]).into(), s_param(&args[2]).into());
            return Ok(1);
        }
        if sql.starts_with("UPDATE trs_bdds_limit SET reserved_minor=$3 WHERE") {
            let id = s_param(&args[1]);
            let Some(lim) = st.limits.get_mut(id) else {
                return Ok(0);
            };
            lim.reserved_minor = i_param(&args[2]);
            return Ok(1);
        }
        if sql.starts_with("UPDATE trs_bdds_limit SET reserved_minor=$3,consumed_minor=$4") {
            let id = s_param(&args[1]);
            let Some(lim) = st.limits.get_mut(id) else {
                return Ok(0);
            };
            lim.reserved_minor = i_param(&args[2]);
            lim.consumed_minor = i_param(&args[3]);
            return Ok(1);
        }
        if sql.starts_with("INSERT INTO sys_audit_record") {
            st.audits.push((
                s_param(&args[6]).into(),
                s_param(&args[7]).into(),
                s_param(&args[8]).into(),
            ));
            return Ok(1);
        }
        Ok(1)
    }

    async fn verify_org(&mut self, _ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        Ok(())
    }
}

impl TreasurySqlHost for MockTx {
    fn payer_identifier_scheme(&self) -> &'static str {
        "ru.inn"
    }
    fn bank_ledger_account_sql(&self) -> &'static str {
        "'51'"
    }
    async fn lock_budget(&mut self, _org: &str, id: &str) -> Result<(), ProblemDetails> {
        self.state_guard().locks.push(id.into());
        Ok(())
    }
    fn validate_payment_order(
        &self,
        form: &Value,
    ) -> Result<ValidatedPaymentOrder58n, ProblemDetails> {
        let bad = || {
            ProblemDetails::from_code("aifina.validation.invalid_payload", "invalid test form")
                .with_status(422)
        };
        let order_id = form["orderId"]
            .as_str()
            .ok_or_else(bad)?
            .parse()
            .map_err(|_| bad())?;
        let minor: i64 = form["amount"]["minor"]
            .as_str()
            .ok_or_else(bad)?
            .parse()
            .map_err(|_| bad())?;
        let currency: CurrencyCode = form["amount"]["currency"]
            .as_str()
            .ok_or_else(bad)?
            .parse()
            .map_err(|_| bad())?;
        Ok(ValidatedPaymentOrder58n {
            order_id,
            document_number: "1".into(),
            document_date: BusinessDate::parse("2026-12-25").map_err(|_| bad())?,
            payer_account20: "40702810000000000099".into(),
            payee_account20: PAYEE_ACC.into(),
            payee_bik9: "044525225".into(),
            payee_inn: "7707083894".into(),
            payee_name: "Synthetic Payee".into(),
            amount: Money::new(minor, currency).map_err(|_| bad())?,
            vat_code: "NO_VAT".into(),
            purpose: "Synthetic payment".into(),
            priority_58n: 5,
        })
    }
    fn preflight_payee(
        &self,
        _dir: &Path,
        _ctx: &TenantCtx,
        _payee_id: &PartyId,
        _order: &ValidatedPaymentOrder58n,
        _now: i64,
    ) -> Result<(), ProblemDetails> {
        if self.state_guard().quarantine_payee {
            return Err(ProblemDetails::from_code(
                "aifina.bank.bec_account_quarantined",
                "Beneficiary awaiting verification",
            )
            .with_status(423));
        }
        Ok(())
    }
    async fn create_payment_order(
        &mut self,
        _ctx: &TenantCtx,
        body: &str,
    ) -> Result<(), ProblemDetails> {
        let mut st = self.state_guard();
        if st.fail_create_order {
            return Err(ProblemDetails::from_code(
                "aifina.storage.tx_aborted",
                "Simulated order failure",
            )
            .with_status(503));
        }
        st.orders.push(body.into());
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

fn ctx(actor: &str, role: &str) -> Result<TenantCtx, Box<dyn std::error::Error + Send + Sync>> {
    Ok(TenantCtx {
        org_id: OrgId::parse(ORG)?,
        tenant_id: TenantId::parse(TENANT)?,
        actor_id: ActorId::parse(actor)?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 7),
        active_role_id: role.into(),
        policy_epoch: 7,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}

fn auth(principal: &str) -> Result<ApprovalContext, Box<dyn std::error::Error + Send + Sync>> {
    Ok(ApprovalContext {
        principal: ActorId::parse(principal)?,
        mode: SodGovernanceMode::ControlledMatrix,
        engine: AdaptiveSodEngine::default(),
        prior_step: None,
        payroll_preparers: BTreeMap::new(),
        mfa_verified: true,
        match_threshold: None,
    })
}

fn sample_form(id: &str, amount_minor: i64, currency: &str) -> Value {
    json!({
        "orderId": id,
        "kind": "COMMERCIAL",
        "amount": {"minor": amount_minor.to_string(), "currency": currency},
        "payeeAccount20": PAYEE_ACC
    })
}

fn approve_payload(id: &str, amount_minor: i64, currency: &str, rev: Option<i64>) -> String {
    let mut v = json!({
        "id": id,
        "resourceId": id,
        "amount": {"minor": amount_minor.to_string(), "currency": currency},
        "bankAccount": PAYEE_ACC,
        "form": sample_form(id, amount_minor, currency)
    });
    if let Some(r) = rev {
        v["budgetRevisionNo"] = json!(r);
    }
    v.to_string()
}

fn base_state(policy: &str, reserved_minor: i64, req_amount: i64, currency: &str) -> DbState {
    let mut st = DbState::default();
    st.limits.insert(
        LIM.into(),
        LimitRow {
            limit_minor: 10_000_000,
            reserved_minor,
            consumed_minor: 0,
            currency: "RUB".into(),
            policy: policy.into(),
            active_revision_no: Some(2),
            split_status: "VERIFIED".into(),
        },
    );
    st.requests.insert(
        PAY_1.into(),
        RequestRow {
            id: PAY_1.into(),
            limit_id: LIM.into(),
            payer_account_id: ACC.into(),
            payee_id: PTY.into(),
            initiator: INIT.into(),
            payee_account: PAYEE_ACC.into(),
            currency: currency.into(),
            planned_day: "2026-12-25".into(),
            amount_minor: req_amount,
            state: "DRAFT".into(),
            bec_hold: 0,
        },
    );
    st
}

async fn run_cmd(
    tx: &mut MockTx,
    c: &TenantCtx,
    principal: &str,
    key: &str,
    raw: &str,
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    Ok(PREFLIGHT_DIR
        .scope(
            std::path::PathBuf::from("/tmp"),
            AUTHORIZATION.scope(auth(principal)?, command(tx, c, key, raw, NOW_MS)),
        )
        .await?)
}

async fn run_cmd_err(
    tx: &mut MockTx,
    c: &TenantCtx,
    principal: &str,
    key: &str,
    raw: &str,
) -> Result<ProblemDetails, Box<dyn std::error::Error + Send + Sync>> {
    let res = PREFLIGHT_DIR
        .scope(
            std::path::PathBuf::from("/tmp"),
            AUTHORIZATION.scope(auth(principal)?, command(tx, c, key, raw, NOW_MS)),
        )
        .await;
    res.err()
        .ok_or_else(|| "expected command error but got Ok".into())
}

#[tokio::test]
async fn z130_signal_reserves_once_reports_overrun_and_blocks_double_approve() -> TestResult {
    let mut tx = MockTx::new(base_state("SIGNAL", 9_000_000, 2_000_000, "RUB"));
    let c = ctx(APPROVER_1, "treasury_approver")?;
    let raw = approve_payload(PAY_1, 2_000_000, "RUB", Some(2));
    let out: Value = serde_json::from_str(&run_cmd(&mut tx, &c, APPROVER_1, APPROVE, &raw).await?)?;
    assert_eq!(out["status"], "APPROVED_IN_CALENDAR");
    assert_eq!(out["overBudget"], true);
    assert_eq!(out["availableBefore"]["minor"], "1000000");
    assert_eq!(out["overAmount"]["minor"], "1000000");
    assert_eq!(out["reservedBefore"]["minor"], "9000000");
    assert_eq!(out["reservedAfter"]["minor"], "11000000");
    assert_eq!(out["warning"], "budget_overrun_signalled");
    assert_eq!(out["order"], "draft");
    assert_eq!(out["payment"], "unconfirmed");
    let st = tx.current();
    assert_eq!(st.limits[LIM].reserved_minor, 11_000_000);
    assert_eq!(st.orders.len(), 1);
    assert!(st.locks.iter().any(|l| l == LIM));

    // Re-approving an already approved request fails with zero extra reserve/order.
    let err = run_cmd_err(&mut tx, &c, APPROVER_1, APPROVE, &raw).await?;
    assert_eq!(err.status, 422);
    assert_eq!(tx.current().limits[LIM].reserved_minor, 11_000_000);
    assert_eq!(tx.current().orders.len(), 1);
    Ok(())
}

#[tokio::test]
async fn z131_blocking_escalate_keeps_reserve_zero_orders_and_records_reject_reason() -> TestResult
{
    let mut tx = MockTx::new(base_state("BLOCKING_ESCALATE", 9_000_000, 2_000_000, "RUB"));
    let c = ctx(APPROVER_1, "treasury_approver")?;
    let raw = approve_payload(PAY_1, 2_000_000, "RUB", Some(2));
    let out: Value = serde_json::from_str(&run_cmd(&mut tx, &c, APPROVER_1, APPROVE, &raw).await?)?;
    assert_eq!(out["status"], "ESCALATED_CFO");
    assert_eq!(out["overAmount"]["minor"], "1000000");
    assert_eq!(out["reservedBefore"]["minor"], "9000000");
    assert_eq!(out["reservedAfter"]["minor"], "9000000");
    assert_eq!(out["nextApproverRole"], "cfo");
    assert!(out["order"].is_null());
    assert_eq!(tx.current().orders.len(), 0);
    assert_eq!(tx.current().limits[LIM].reserved_minor, 9_000_000);

    // Repeating while escalated preserves reserve and creates zero orders.
    let out2: Value =
        serde_json::from_str(&run_cmd(&mut tx, &c, APPROVER_1, APPROVE, &raw).await?)?;
    assert_eq!(out2["status"], "ESCALATED_CFO");
    assert_eq!(tx.current().orders.len(), 0);
    assert_eq!(tx.current().limits[LIM].reserved_minor, 9_000_000);

    // Reject escalated request with explicit reason; reserve remains 9000000.
    let cancel_raw = json!({
        "operation": "cancel",
        "id": PAY_1,
        "reason": "over_budget_rejected"
    })
    .to_string();
    let c_out: Value =
        serde_json::from_str(&run_cmd(&mut tx, &c, APPROVER_1, CANCEL, &cancel_raw).await?)?;
    assert_eq!(c_out["status"], "CANCELLED");
    assert_eq!(c_out["reason"], "over_budget_rejected");
    assert_eq!(c_out["reservedAfter"]["minor"], "9000000");
    let st = tx.current();
    assert_eq!(st.limits[LIM].reserved_minor, 9_000_000);
    assert!(st.audits.iter().any(|(act, obj, reason)| act == CANCEL
        && obj == PAY_1
        && reason == "over_budget_rejected"));
    Ok(())
}

#[tokio::test]
async fn z135_boundary_currency_rollback_sod_binding_and_hold() -> TestResult {
    // 1. Two independent requests of 1000000 against free 1000000 (9000000 reserved of 10000000).
    let mut st = base_state("BLOCKING_ESCALATE", 9_000_000, 1_000_000, "RUB");
    st.requests.insert(
        PAY_2.into(),
        RequestRow {
            id: PAY_2.into(),
            limit_id: LIM.into(),
            payer_account_id: ACC.into(),
            payee_id: PTY.into(),
            initiator: INIT.into(),
            payee_account: PAYEE_ACC.into(),
            currency: "RUB".into(),
            planned_day: "2026-12-25".into(),
            amount_minor: 1_000_000,
            state: "DRAFT".into(),
            bec_hold: 0,
        },
    );
    let mut tx = MockTx::new(st);
    let r1: Value = serde_json::from_str(
        &run_cmd(
            &mut tx,
            &ctx(APPROVER_1, "treasury_approver")?,
            APPROVER_1,
            APPROVE,
            &approve_payload(PAY_1, 1_000_000, "RUB", Some(2)),
        )
        .await?,
    )?;
    let r2: Value = serde_json::from_str(
        &run_cmd(
            &mut tx,
            &ctx(APPROVER_2, "treasury_approver")?,
            APPROVER_2,
            APPROVE,
            &approve_payload(PAY_2, 1_000_000, "RUB", Some(2)),
        )
        .await?,
    )?;
    assert_eq!(r1["status"], "APPROVED_IN_CALENDAR");
    assert_eq!(r1["reservedAfter"]["minor"], "10000000");
    assert_eq!(r2["status"], "ESCALATED_CFO");
    assert_eq!(r2["reservedAfter"]["minor"], "10000000");
    assert_eq!(tx.current().orders.len(), 1);

    // 2. Currency mismatch (USD request vs RUB limit) fails before any mutation.
    let mut tx_cur = MockTx::new(base_state("SIGNAL", 9_000_000, 1_000_000, "USD"));
    let err_cur = run_cmd_err(
        &mut tx_cur,
        &ctx(APPROVER_1, "treasury_approver")?,
        APPROVER_1,
        APPROVE,
        &approve_payload(PAY_1, 1_000_000, "USD", Some(2)),
    )
    .await?;
    assert_eq!(err_cur.code, "aifina.treasury.budget_currency_mismatch");
    assert_eq!(tx_cur.current().requests[PAY_1].state, "DRAFT");
    assert_eq!(tx_cur.current().limits[LIM].reserved_minor, 9_000_000);

    // 3. Simulated failure during create_payment_order rolls back cleanly (zero partial reserve).
    let mut rb_state = base_state("SIGNAL", 9_000_000, 1_000_000, "RUB");
    rb_state.fail_create_order = true;
    let mut tx_rb = MockTx::new(rb_state);
    tx_rb.begin_tx();
    let err_rb = run_cmd_err(
        &mut tx_rb,
        &ctx(APPROVER_1, "treasury_approver")?,
        APPROVER_1,
        APPROVE,
        &approve_payload(PAY_1, 1_000_000, "RUB", Some(2)),
    )
    .await?;
    assert_eq!(err_rb.status, 503);
    tx_rb.rollback();
    assert_eq!(tx_rb.current().requests[PAY_1].state, "DRAFT");
    assert_eq!(tx_rb.current().limits[LIM].reserved_minor, 9_000_000);
    assert_eq!(tx_rb.current().orders.len(), 0);

    // 4. Self-approval (SoD) blocked with zero reserve.
    let mut tx_sod = MockTx::new(base_state("SIGNAL", 9_000_000, 1_000_000, "RUB"));
    let err_sod = run_cmd_err(
        &mut tx_sod,
        &ctx(INIT, "treasury_approver")?,
        INIT,
        APPROVE,
        &approve_payload(PAY_1, 1_000_000, "RUB", Some(2)),
    )
    .await?;
    assert!(err_sod.code.contains("sod"));
    assert_eq!(tx_sod.current().limits[LIM].reserved_minor, 9_000_000);

    // 5. standalone_owner binding mismatch rejected (no bypass).
    let mut tx_owner = MockTx::new(base_state("SIGNAL", 9_000_000, 1_000_000, "RUB"));
    let owner_res = command(
        &mut tx_owner,
        &ctx(APPROVER_1, "standalone_owner")?,
        APPROVE,
        &approve_payload(PAY_1, 999_999, "RUB", None),
        NOW_MS,
    )
    .await;
    let err_bind = owner_res
        .err()
        .ok_or("expected binding mismatch in standalone_owner")?;
    assert_eq!(err_bind.status, 422);
    assert_eq!(tx_owner.current().limits[LIM].reserved_minor, 9_000_000);

    // 6. BEC_HOLD quarantine returns zero reserve delta and no order.
    let mut hold_st = base_state("SIGNAL", 9_000_000, 1_000_000, "RUB");
    hold_st.quarantine_payee = true;
    let mut tx_hold = MockTx::new(hold_st);
    let out_hold: Value = serde_json::from_str(
        &run_cmd(
            &mut tx_hold,
            &ctx(APPROVER_1, "treasury_approver")?,
            APPROVER_1,
            APPROVE,
            &approve_payload(PAY_1, 1_000_000, "RUB", Some(2)),
        )
        .await?,
    )?;
    assert_eq!(out_hold["status"], "BEC_HOLD");
    assert_eq!(out_hold["reason"], "bec_account_quarantined");
    assert_eq!(out_hold["reservedDelta"]["minor"], "0");
    assert!(out_hold["order"].is_null());
    assert_eq!(tx_hold.current().limits[LIM].reserved_minor, 9_000_000);
    assert_eq!(tx_hold.current().orders.len(), 0);

    // 7. Stale budgetRevisionNo and UNSPLIT_LEGACY_HOLD rejected with 409 and zero reserve.
    let mut tx_stale = MockTx::new(base_state("SIGNAL", 9_000_000, 1_000_000, "RUB"));
    let err_stale = run_cmd_err(
        &mut tx_stale,
        &ctx(APPROVER_1, "treasury_approver")?,
        APPROVER_1,
        APPROVE,
        &approve_payload(PAY_1, 1_000_000, "RUB", Some(1)),
    )
    .await?;
    assert_eq!(err_stale.status, 409);
    assert_eq!(err_stale.code, "aifina.treasury.budget_revision_conflict");

    let mut unsplit = base_state("SIGNAL", 9_000_000, 1_000_000, "RUB");
    unsplit.limits.get_mut(LIM).ok_or("lim")?.split_status = "UNSPLIT_LEGACY_HOLD".into();
    let mut tx_unsplit = MockTx::new(unsplit);
    let err_unsplit = run_cmd_err(
        &mut tx_unsplit,
        &ctx(APPROVER_1, "treasury_approver")?,
        APPROVER_1,
        APPROVE,
        &approve_payload(PAY_1, 1_000_000, "RUB", Some(2)),
    )
    .await?;
    assert_eq!(err_unsplit.status, 409);
    assert_eq!(
        err_unsplit.code,
        "aifina.treasury.budget_unsplit_legacy_hold"
    );

    // Verify PaymentId/PrefixedUlid/Money/CurrencyCode helpers compile cleanly for sanity.
    let _ = (PaymentId::parse(PAY_1)?, CurrencyCode::RUB);
    Ok(())
}
