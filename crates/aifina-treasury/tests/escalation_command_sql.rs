//! B41 SQL CommandBus integration tests: Z131, Z132, and Z136 (after Z130 Signal)
//! exercised directly through `treasury_requests::command`.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use aifina_authz::{AdaptiveSodEngine, SodGovernanceMode};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, Money, OrgId, PartyId,
    PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{DualDbSqlTx, SqlCell, SqlParam, SqlRow, ValidatedPaymentOrder58n};
use aifina_treasury::{
    adapters::sql::treasury_requests::{
        APPROVE, AUTHORIZATION, ApprovalContext, ESCALATION_CANCEL_REPLACE, ESCALATION_REJECT,
        ESCALATION_REREVIEW, PREFLIGHT_DIR, TreasurySqlHost, command,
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
const CFO: &str = "usr_01J00000000000000000000002";
const PAY_1: &str = "pay_01J00000000000000000000001";
const PAY_2: &str = "pay_01J00000000000000000000002";
const PAY_3: &str = "pay_01J00000000000000000000003";
const PAYEE_A: &str = "40702810000000000001";
const PAYEE_B: &str = "40702810000000000009";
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
    counter_request_reserved: i64,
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
    quarantine_payee: bool,
}

#[derive(Clone)]
struct MockTx {
    state: Arc<Mutex<DbState>>,
}

impl MockTx {
    fn new(state: DbState) -> Self {
        Self {
            state: Arc::new(Mutex::new(state)),
        }
    }

    fn current(&self) -> DbState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn update_limit(&self, f: impl FnOnce(&mut LimitRow)) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(lim) = st.limits.get_mut(LIM) {
            f(lim);
        }
    }

    fn set_quarantine(&self, held: bool) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.quarantine_payee = held;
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
    SqlRow(
        pairs
            .into_iter()
            .map(|(k, v)| (k.to_owned(), SqlCell::Text(v.to_owned())))
            .collect(),
    )
}

impl DualDbSqlTx for MockTx {
    async fn lock_entity(&mut self, _org_id: &str, _key: &str) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn query_rows(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if sql.starts_with("SELECT reason FROM sys_audit_record") {
            let action = s_param(&args[1]);
            let needle = s_param(&args[2]);
            let out = st
                .audits
                .iter()
                .filter(|(a, _, r)| a == action && r.contains(needle))
                .map(|(_, _, r)| row(vec![("reason", r.as_str())]))
                .collect();
            return Ok(out);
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
            let c_str = lim.limit_minor.to_string();
            let r_str = lim.reserved_minor.to_string();
            let x_str = lim.consumed_minor.to_string();
            let a_str = req.amount_minor.to_string();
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
                ("ceiling", c_str.as_str()),
                ("reserved", r_str.as_str()),
                ("consumed", x_str.as_str()),
                ("priority", "5"),
                ("bucket", "1"),
                ("amount", a_str.as_str()),
            ];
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
        if sql.starts_with("SELECT a.account_20") || sql.starts_with("SELECT c.igk_contract_id") {
            return Ok(vec![row(vec![("article_id", ART)])]);
        }
        if sql.contains("FROM bnk_account b") || sql.contains("FROM trs_budget_scope") {
            return Ok(vec![row(vec![("article_id", ART)])]);
        }
        if sql.contains("FROM bnk_payment_order_58n") {
            return Ok(vec![]);
        }
        if sql.starts_with("SELECT value AS mode FROM org_setting") {
            return Ok(vec![]);
        }
        Ok(vec![])
    }

    async fn execute(&mut self, sql: &str, args: Vec<SqlParam>) -> Result<u64, ProblemDetails> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if sql.starts_with("UPDATE trs_payment_request SET state=$3,bec_quarantine_hold=0") {
            let id = s_param(&args[1]);
            let next = s_param(&args[2]);
            let Some(req) = st.requests.get_mut(id) else {
                return Ok(0);
            };
            if !matches!(req.state.as_str(), "DRAFT" | "BEC_HOLD" | "ESCALATED_CFO") {
                return Ok(0);
            }
            req.state = next.into();
            req.bec_hold = 0;
            return Ok(1);
        }
        if sql.starts_with("UPDATE trs_payment_request SET state='CANCELLED'") {
            let id = s_param(&args[1]);
            let Some(req) = st.requests.get_mut(id) else {
                return Ok(0);
            };
            let allowed = if sql.contains("APPROVED_IN_CALENDAR") {
                matches!(
                    req.state.as_str(),
                    "APPROVED_IN_CALENDAR" | "ESCALATED_CFO" | "BEC_HOLD"
                )
            } else {
                matches!(req.state.as_str(), "ESCALATED_CFO" | "BEC_HOLD")
            };
            if !allowed {
                return Ok(0);
            }
            req.state = "CANCELLED".into();
            req.bec_hold = 0;
            return Ok(1);
        }
        if sql.starts_with("UPDATE trs_payment_request SET state='APPROVED_IN_CALENDAR'") {
            let id = s_param(&args[1]);
            let Some(req) = st.requests.get_mut(id) else {
                return Ok(0);
            };
            if req.state != "ESCALATED_CFO" {
                return Ok(0);
            }
            req.state = "APPROVED_IN_CALENDAR".into();
            req.bec_hold = 0;
            return Ok(1);
        }
        if sql.starts_with("INSERT INTO trs_payment_request") {
            let req_id = s_param(&args[1]).to_owned();
            st.requests.insert(
                req_id.clone(),
                RequestRow {
                    id: req_id,
                    limit_id: s_param(&args[2]).to_owned(),
                    payer_account_id: s_param(&args[3]).to_owned(),
                    payee_id: s_param(&args[4]).to_owned(),
                    initiator: s_param(&args[5]).to_owned(),
                    payee_account: s_param(&args[6]).to_owned(),
                    currency: s_param(&args[7]).to_owned(),
                    planned_day: s_param(&args[9]).to_owned(),
                    amount_minor: i_param(&args[12]),
                    state: s_param(&args[13]).to_owned(),
                    bec_hold: i_param(&args[14]),
                },
            );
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
        if sql.starts_with("UPDATE trs_budget_counter SET request_reserved_minor=$3") {
            let id = s_param(&args[1]);
            let Some(lim) = st.limits.get_mut(id) else {
                return Ok(0);
            };
            lim.counter_request_reserved = i_param(&args[2]);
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
    async fn lock_budget(&mut self, _org: &str, _id: &str) -> Result<(), ProblemDetails> {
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
            payee_account20: PAYEE_A.into(),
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
        if self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .quarantine_payee
        {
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
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .orders
            .push(body.into());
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

fn base_state(policy: &str) -> DbState {
    let mut st = DbState::default();
    st.limits.insert(
        LIM.into(),
        LimitRow {
            limit_minor: 10_000_000,
            reserved_minor: 9_000_000,
            consumed_minor: 0,
            currency: "RUB".into(),
            policy: policy.into(),
            active_revision_no: Some(1),
            split_status: "VERIFIED".into(),
            counter_request_reserved: 9_000_000,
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
            payee_account: PAYEE_A.into(),
            currency: "RUB".into(),
            planned_day: "2026-12-25".into(),
            amount_minor: 2_000_000,
            state: "DRAFT".into(),
            bec_hold: 0,
        },
    );
    st
}

fn approve_payload(id: &str, amount_minor: i64, payee: &str, rev: Option<i64>) -> String {
    let mut v = json!({
        "id": id,
        "resourceId": id,
        "amount": {"minor": amount_minor.to_string(), "currency": "RUB"},
        "bankAccount": payee,
        "form": {
            "orderId": id,
            "kind": "COMMERCIAL",
            "amount": {"minor": amount_minor.to_string(), "currency": "RUB"},
            "payeeAccount20": payee
        }
    });
    if let Some(r) = rev {
        v["budgetRevisionNo"] = json!(r);
    }
    v.to_string()
}

async fn run_cmd(
    tx: &mut MockTx,
    c: &TenantCtx,
    principal: &str,
    key: &str,
    raw: &str,
) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
    let out = PREFLIGHT_DIR
        .scope(
            std::path::PathBuf::from("/tmp"),
            AUTHORIZATION.scope(auth(principal)?, command(tx, c, key, raw, NOW_MS)),
        )
        .await?;
    Ok(serde_json::from_str(&out)?)
}

async fn run_cmd_err(
    tx: &mut MockTx,
    c: &TenantCtx,
    principal: &str,
    key: &str,
    raw: &str,
) -> Result<ProblemDetails, Box<dyn std::error::Error + Send + Sync>> {
    PREFLIGHT_DIR
        .scope(
            std::path::PathBuf::from("/tmp"),
            AUTHORIZATION.scope(auth(principal)?, command(tx, c, key, raw, NOW_MS)),
        )
        .await
        .err()
        .ok_or_else(|| "expected command error".into())
}

#[tokio::test]
async fn z131_command_rejects_escalation_with_reason_and_replays() -> TestResult {
    let mut tx = MockTx::new(base_state("BLOCKING_ESCALATE"));
    let cfo = ctx(CFO, "cfo")?;

    let esc = run_cmd(
        &mut tx,
        &cfo,
        CFO,
        APPROVE,
        &approve_payload(PAY_1, 2_000_000, PAYEE_A, Some(1)),
    )
    .await?;
    assert_eq!(esc["status"], "ESCALATED_CFO");
    assert_eq!(esc["nextApproverRole"], "cfo");
    assert_eq!(esc["overAmount"]["minor"], "1000000");
    assert_eq!(tx.current().limits[LIM].reserved_minor, 9_000_000);
    assert_eq!(tx.current().orders.len(), 0);

    // Unauthorized role cannot reject.
    let viewer = ctx(CFO, "viewer")?;
    let rej_403 = run_cmd_err(
        &mut tx,
        &viewer,
        CFO,
        ESCALATION_REJECT,
        &json!({"id": PAY_1, "attemptKey": "k-rej-403", "reason": "no"}).to_string(),
    )
    .await?;
    assert_eq!(rej_403.status, 403);

    // Empty reason fails 422.
    let empty_err = run_cmd_err(
        &mut tx,
        &cfo,
        CFO,
        ESCALATION_REJECT,
        &json!({"id": PAY_1, "attemptKey": "k-rej-empty", "reason": "   "}).to_string(),
    )
    .await?;
    assert_eq!(empty_err.status, 422);

    // Valid rejection with reason leaves reserve at 9M and 0 orders.
    let rej_body =
        json!({"id": PAY_1, "attemptKey": "k-rej-131", "reason": "over_limit_denied"}).to_string();
    let rej = run_cmd(&mut tx, &cfo, CFO, ESCALATION_REJECT, &rej_body).await?;
    assert_eq!(rej["status"], "CANCELLED");
    assert_eq!(rej["reason"], "over_limit_denied");
    assert_eq!(rej["reservedDelta"]["minor"], "0");
    assert_eq!(rej["replayed"], false);
    assert_eq!(tx.current().limits[LIM].reserved_minor, 9_000_000);
    assert_eq!(tx.current().orders.len(), 0);

    // Replay returns saved outcome without duplicating audit rows.
    let audit_count = tx.current().audits.len();
    let replay = run_cmd(&mut tx, &cfo, CFO, ESCALATION_REJECT, &rej_body).await?;
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["reason"], "over_limit_denied");
    assert_eq!(tx.current().audits.len(), audit_count);

    // Same key with changed reason fails 409 payload mismatch.
    let mismatch = run_cmd_err(
        &mut tx,
        &cfo,
        CFO,
        ESCALATION_REJECT,
        &json!({"id": PAY_1, "attemptKey": "k-rej-131", "reason": "different"}).to_string(),
    )
    .await?;
    assert_eq!(mismatch.status, 409);
    assert_eq!(mismatch.code, "aifina.idempotency.payload_mismatch");
    Ok(())
}

#[tokio::test]
async fn z132_command_rereview_pins_revision_blocks_self_and_approves_v2() -> TestResult {
    let mut tx = MockTx::new(base_state("BLOCKING_ESCALATE"));
    let cfo = ctx(CFO, "cfo")?;
    let init_cfo = ctx(INIT, "cfo")?;

    let esc = run_cmd(
        &mut tx,
        &cfo,
        CFO,
        APPROVE,
        &approve_payload(PAY_1, 2_000_000, PAYEE_A, Some(1)),
    )
    .await?;
    assert_eq!(esc["status"], "ESCALATED_CFO");

    // Re-approving an escalated request via APPROVE without budgetRevisionNo fails 409.
    let unpinned = run_cmd_err(
        &mut tx,
        &cfo,
        CFO,
        APPROVE,
        &approve_payload(PAY_1, 2_000_000, PAYEE_A, None),
    )
    .await?;
    assert_eq!(unpinned.status, 409);
    assert_eq!(unpinned.code, "aifina.treasury.budget_revision_conflict");

    // Publish budget revision 2 with insufficient limit 10_500_000 first.
    tx.update_limit(|l| {
        l.limit_minor = 10_500_000;
        l.active_revision_no = Some(2);
    });

    // Stale revision 1 fails 409.
    let rr_form = json!({
        "orderId": PAY_1,
        "kind": "COMMERCIAL",
        "amount": {"minor": "2000000", "currency": "RUB"},
        "payeeAccount20": PAYEE_A
    });
    let stale = run_cmd_err(
        &mut tx,
        &cfo,
        CFO,
        ESCALATION_REREVIEW,
        &json!({
            "id": PAY_1,
            "attemptKey": "k-rr-stale",
            "budgetRevisionNo": 1,
            "amount": {"minor": "2000000", "currency": "RUB"},
            "payeeAccount": PAYEE_A,
            "form": rr_form
        })
        .to_string(),
    )
    .await?;
    assert_eq!(stale.status, 409);
    assert_eq!(stale.code, "aifina.treasury.budget_revision_conflict");

    // Initiator under second role ("cfo") is denied 403.
    let self_err = run_cmd_err(
        &mut tx,
        &init_cfo,
        INIT,
        ESCALATION_REREVIEW,
        &json!({
            "id": PAY_1,
            "attemptKey": "k-rr-self",
            "budgetRevisionNo": 2,
            "amount": {"minor": "2000000", "currency": "RUB"},
            "payeeAccount": PAYEE_A,
            "form": rr_form
        })
        .to_string(),
    )
    .await?;
    assert_eq!(self_err.status, 403);
    assert_eq!(self_err.code, "aifina.auth.sod_conflict");

    // Still short on v2 stays ESCALATED_CFO with zero reserve change.
    let short = run_cmd(
        &mut tx,
        &cfo,
        CFO,
        ESCALATION_REREVIEW,
        &json!({
            "id": PAY_1,
            "attemptKey": "k-rr-short",
            "budgetRevisionNo": 2,
            "amount": {"minor": "2000000", "currency": "RUB"},
            "payeeAccount": PAYEE_A,
            "form": rr_form
        })
        .to_string(),
    )
    .await?;
    assert_eq!(short["status"], "ESCALATED_CFO");
    assert_eq!(short["reservedDelta"]["minor"], "0");
    assert_eq!(tx.current().orders.len(), 0);

    // Raise v3 to 11_000_000, quarantine payee -> BEC blocks approval.
    tx.update_limit(|l| {
        l.limit_minor = 11_000_000;
        l.active_revision_no = Some(3);
    });
    tx.set_quarantine(true);
    let bec_err = run_cmd_err(
        &mut tx,
        &cfo,
        CFO,
        ESCALATION_REREVIEW,
        &json!({
            "id": PAY_1,
            "attemptKey": "k-rr-bec",
            "budgetRevisionNo": 3,
            "amount": {"minor": "2000000", "currency": "RUB"},
            "payeeAccount": PAYEE_A,
            "form": {
                "orderId": PAY_1,
                "kind": "COMMERCIAL",
                "amount": {"minor": "2000000", "currency": "RUB"},
                "payeeAccount20": PAYEE_A
            }
        })
        .to_string(),
    )
    .await?;
    assert_eq!(bec_err.code, "aifina.bank.bec_account_quarantined");

    // Clear quarantine -> independent CFO approves on v3 with 1 order and reserve 11M.
    tx.set_quarantine(false);
    let ok = run_cmd(
        &mut tx,
        &cfo,
        CFO,
        ESCALATION_REREVIEW,
        &json!({
            "id": PAY_1,
            "attemptKey": "k-rr-ok",
            "budgetRevisionNo": 3,
            "amount": {"minor": "2000000", "currency": "RUB"},
            "payeeAccount": PAYEE_A,
            "form": {
                "orderId": PAY_1,
                "kind": "COMMERCIAL",
                "amount": {"minor": "2000000", "currency": "RUB"},
                "payeeAccount20": PAYEE_A
            }
        })
        .to_string(),
    )
    .await?;
    assert_eq!(ok["status"], "APPROVED_IN_CALENDAR");
    assert_eq!(ok["reservedAfter"]["minor"], "11000000");
    assert_eq!(ok["order"], "draft");
    assert_eq!(tx.current().limits[LIM].reserved_minor, 11_000_000);
    assert_eq!(
        tx.current().limits[LIM].counter_request_reserved,
        11_000_000
    );
    assert_eq!(tx.current().orders.len(), 1);
    Ok(())
}

#[tokio::test]
async fn z136_command_after_z130_signal_invalidates_binding_and_replaces_once() -> TestResult {
    let mut tx = MockTx::new(base_state("SIGNAL"));
    let cfo = ctx(CFO, "cfo")?;

    // Z130 Signal approval -> reserved 11M, 1 draft order.
    let sig = run_cmd(
        &mut tx,
        &cfo,
        CFO,
        APPROVE,
        &approve_payload(PAY_1, 2_000_000, PAYEE_A, Some(1)),
    )
    .await?;
    assert_eq!(sig["status"], "APPROVED_IN_CALENDAR");
    assert_eq!(sig["overBudget"], true);
    assert_eq!(sig["reservedAfter"]["minor"], "11000000");
    assert_eq!(tx.current().orders.len(), 1);

    // Changing amount or payee on APPROVE fails with zero extra reserve or orders.
    assert_eq!(
        run_cmd_err(
            &mut tx,
            &cfo,
            CFO,
            APPROVE,
            &approve_payload(PAY_1, 2_100_000, PAYEE_A, Some(1)),
        )
        .await?
        .status,
        422
    );

    // Invalid replacement amount fails 422.
    assert_eq!(
        run_cmd_err(
            &mut tx,
            &cfo,
            CFO,
            ESCALATION_CANCEL_REPLACE,
            &json!({
                "id": PAY_1,
                "newRequestId": PAY_2,
                "attemptKey": "k-cr-zero",
                "newAmount": {"minor": "0", "currency": "RUB"},
                "newPayeeAccount": PAYEE_B,
                "becVerified": false
            })
            .to_string(),
        )
        .await?
        .status,
        422
    );

    // Cancel and replace with unverified payee -> releases 2M once (11M -> 9M), new row in BEC_HOLD.
    let cr_body = json!({
        "id": PAY_1,
        "newRequestId": PAY_2,
        "attemptKey": "k-cr-136",
        "newAmount": {"minor": "2100000", "currency": "RUB"},
        "newPayeeAccount": PAYEE_B,
        "becVerified": false
    })
    .to_string();
    let cr = run_cmd(&mut tx, &cfo, CFO, ESCALATION_CANCEL_REPLACE, &cr_body).await?;
    assert_eq!(cr["status"], "CANCELLED");
    assert_eq!(cr["newStatus"], "BEC_HOLD");
    assert_eq!(cr["linkedPreviousRequestId"], PAY_1);
    assert_eq!(cr["releasedAmount"]["minor"], "2000000");
    assert_eq!(cr["reservedAfter"]["minor"], "9000000");
    assert_eq!(tx.current().limits[LIM].reserved_minor, 9_000_000);
    assert_eq!(tx.current().limits[LIM].counter_request_reserved, 9_000_000);
    assert_eq!(tx.current().requests[PAY_2].state, "BEC_HOLD");

    // Replay returns saved outcome without double-release.
    let replay = run_cmd(&mut tx, &cfo, CFO, ESCALATION_CANCEL_REPLACE, &cr_body).await?;
    assert_eq!(replay["replayed"], true);
    assert_eq!(tx.current().limits[LIM].reserved_minor, 9_000_000);

    // Attempting to cancel-and-replace the already CANCELLED request with a NEW key fails 409.
    let terminal = run_cmd_err(
        &mut tx,
        &cfo,
        CFO,
        ESCALATION_CANCEL_REPLACE,
        &json!({
            "id": PAY_1,
            "newRequestId": PAY_3,
            "attemptKey": "k-cr-new-key-terminal",
            "newAmount": {"minor": "2100000", "currency": "RUB"},
            "newPayeeAccount": PAYEE_B,
            "becVerified": true
        })
        .to_string(),
    )
    .await?;
    assert_eq!(terminal.status, 409);
    assert_eq!(terminal.code, "aifina.treasury.escalation_state_conflict");
    assert_eq!(tx.current().limits[LIM].reserved_minor, 9_000_000);
    Ok(())
}
