//! Transactional SQL wiring checks for `treasury.payment_request.replace` (B44: Z136/Z137).
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, Money, OrgId, PartyId,
    PaymentId, PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{DualDbSqlTx, SqlCell, SqlParam, SqlRow, ValidatedPaymentOrder58n};
use aifina_treasury::{
    adapters::sql::treasury_requests::{
        APPROVE, AUTHORIZATION, ApprovalContext, REPLACE, REPLACEMENT_ENABLED, TreasurySqlHost,
        command, command_ability, lineage_for_source,
    },
    dedup::StatementRow,
    payment_request::{PaymentRequestDraft, PaymentRequestState},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PAYEE_OLD: &str = "40702810000000000001";
const PAYEE_NEW: &str = "40702810000000000002";

struct ReqRow {
    draft: PaymentRequestDraft,
    state: PaymentRequestState,
    paid_minor: i64,
    settled_rows_jcs: String,
    bec_hold: i64,
}

struct LimitRow {
    limit_minor: i64,
    reserved_minor: i64,
    consumed_minor: i64,
}

struct DualCounterRow {
    currency_code: String,
    split_status: String,
    request_reserved_minor: i64,
}

struct AuditRow {
    org_id: String,
    action: String,
    object_id: String,
    reason: String,
}

struct SqlHost {
    org_id: OrgId,
    requests: BTreeMap<String, ReqRow>,
    orders: BTreeMap<String, &'static str>,
    limits: BTreeMap<String, LimitRow>,
    counters: BTreeMap<String, DualCounterRow>,
    audit: Vec<AuditRow>,
    locks: Vec<String>,
}

impl SqlHost {
    fn seed(
        org_id: OrgId,
        req_id: PaymentId,
        limit_id: &PrefixedUlid,
        state: PaymentRequestState,
        amount_minor: i64,
        paid_minor: i64,
    ) -> Check<Self> {
        let day = BusinessDate::new(2026, 12, 25)?;
        let draft = PaymentRequestDraft {
            org_id: org_id.clone(),
            id: req_id.clone(),
            limit_id: limit_id.clone(),
            initiator: ActorId::from_parts(1, 0, 1),
            payer_account_id: PrefixedUlid::from_parts("bnk", 1, 0, 1)?,
            payee_id: PartyId::from_parts(1, 0, 1),
            payee_account: PAYEE_OLD.into(),
            earmarked_contract: None,
            planned_day: day,
            statutory_priority_21: 5,
            priority_bucket: 1,
            amount: Money::new(amount_minor, CurrencyCode::RUB)?,
        };
        let mut requests = BTreeMap::new();
        requests.insert(
            req_id.to_string(),
            ReqRow {
                draft,
                state,
                paid_minor,
                settled_rows_jcs: "{}".into(),
                bec_hold: i64::from(state == PaymentRequestState::BecHold),
            },
        );
        let mut limits = BTreeMap::new();
        limits.insert(
            limit_id.to_string(),
            LimitRow {
                limit_minor: 10_000_000,
                reserved_minor: 11_000_000,
                consumed_minor: 0,
            },
        );
        let mut counters = BTreeMap::new();
        counters.insert(
            limit_id.to_string(),
            DualCounterRow {
                currency_code: "RUB".into(),
                split_status: "SPLIT_ACTIVE".into(),
                request_reserved_minor: 11_000_000,
            },
        );
        Ok(Self {
            org_id,
            requests,
            orders: BTreeMap::new(),
            limits,
            counters,
            audit: Vec::new(),
            locks: Vec::new(),
        })
    }

    fn text(args: &[SqlParam], idx: usize) -> Result<String, ProblemDetails> {
        match args.get(idx) {
            Some(SqlParam::Text(s)) => Ok(s.clone()),
            other => Err(err(format!("expected text arg {idx}, got {other:?}"))),
        }
    }

    fn int(args: &[SqlParam], idx: usize) -> Result<i64, ProblemDetails> {
        match args.get(idx) {
            Some(SqlParam::Int(n)) => Ok(*n),
            other => Err(err(format!("expected int arg {idx}, got {other:?}"))),
        }
    }

    fn state_str(s: PaymentRequestState) -> &'static str {
        match s {
            PaymentRequestState::Draft => "DRAFT",
            PaymentRequestState::BecHold => "BEC_HOLD",
            PaymentRequestState::EscalatedCfo => "ESCALATED_CFO",
            PaymentRequestState::ApprovedInCalendar => "APPROVED_IN_CALENDAR",
            PaymentRequestState::PartiallyPaid => "PARTIALLY_PAID",
            PaymentRequestState::Paid => "PAID",
            PaymentRequestState::Cancelled => "CANCELLED",
        }
    }

    fn parse_state(s: &str) -> Result<PaymentRequestState, ProblemDetails> {
        serde_json::from_value(json!(s)).map_err(|e| err(e.to_string()))
    }
}

fn err(msg: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.test.sql", msg.into()).with_status(500)
}

fn row(pairs: Vec<(&str, String)>) -> SqlRow {
    SqlRow(
        pairs
            .into_iter()
            .map(|(k, v)| (k.to_owned(), SqlCell::Text(v)))
            .collect(),
    )
}

impl DualDbSqlTx for SqlHost {
    async fn lock_entity(&mut self, org_id: &str, key: &str) -> Result<(), ProblemDetails> {
        self.locks.push(format!("{org_id}:{key}"));
        Ok(())
    }

    async fn query_rows(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        let org = Self::text(&args, 0)?;
        if org != self.org_id.as_str() {
            return Ok(Vec::new());
        }
        if sql.contains("FROM sys_audit_record") && sql.contains("replace(reason") {
            let action = Self::text(&args, 1)?;
            let needle = Self::text(&args, 2)?;
            return Ok(self
                .audit
                .iter()
                .filter(|a| a.org_id == org && a.action == action && a.reason.contains(&needle))
                .map(|a| row(vec![("reason", a.reason.clone())]))
                .collect());
        }
        if sql.contains("FROM sys_audit_record") && sql.contains("object_id=$3") {
            let action = Self::text(&args, 1)?;
            let obj = Self::text(&args, 2)?;
            return Ok(self
                .audit
                .iter()
                .rev()
                .filter(|a| a.org_id == org && a.action == action && a.object_id == obj)
                .map(|a| row(vec![("reason", a.reason.clone())]))
                .collect());
        }
        if sql.starts_with("SELECT limit_id FROM trs_payment_request") {
            let id = Self::text(&args, 1)?;
            return Ok(self
                .requests
                .get(&id)
                .map(|r| row(vec![("limit_id", r.draft.limit_id.to_string())]))
                .into_iter()
                .collect());
        }
        if sql.contains("FROM trs_payment_request p JOIN balances b") {
            let id = Self::text(&args, 3)?;
            let Some(req) = self.requests.get(&id) else {
                return Ok(Vec::new());
            };
            let lim = &self.limits[req.draft.limit_id.as_str()];
            return Ok(vec![row(vec![
                ("id", req.draft.limit_id.to_string()),
                ("currency_code", req.draft.amount.currency.to_string()),
                ("ceiling", lim.limit_minor.to_string()),
                ("reserved", lim.reserved_minor.to_string()),
                ("consumed", lim.consumed_minor.to_string()),
                ("policy", "SIGNAL".into()),
                ("request_id", req.draft.id.to_string()),
                ("limit_id", req.draft.limit_id.to_string()),
                ("payer_account_id", req.draft.payer_account_id.to_string()),
                ("payee_id", req.draft.payee_id.to_string()),
                ("initiator_principal_id", req.draft.initiator.to_string()),
                ("payee_account", req.draft.payee_account.clone()),
                ("request_currency", req.draft.amount.currency.to_string()),
                ("planned_day", req.draft.planned_day.to_string()),
                ("priority", req.draft.statutory_priority_21.to_string()),
                ("bucket", req.draft.priority_bucket.to_string()),
                ("amount", req.draft.amount.minor.to_string()),
                ("state", Self::state_str(req.state).into()),
                ("settled_rows_jcs", req.settled_rows_jcs.clone()),
            ])]);
        }
        if sql.starts_with("SELECT state FROM bnk_payment_order_58n") {
            let id = Self::text(&args, 1)?;
            return Ok(self
                .orders
                .get(&id)
                .filter(|s| **s != "DRAFT")
                .map(|s| row(vec![("state", (*s).into())]))
                .into_iter()
                .collect());
        }
        if sql.contains("FROM trs_budget_counter") {
            let lim_id = Self::text(&args, 1)?;
            return Ok(self
                .counters
                .get(&lim_id)
                .map(|c| {
                    row(vec![
                        ("currency_code", c.currency_code.clone()),
                        ("split_status", c.split_status.clone()),
                        (
                            "request_reserved_minor",
                            c.request_reserved_minor.to_string(),
                        ),
                    ])
                })
                .into_iter()
                .collect());
        }
        Err(err(format!("unexpected query: {sql}")))
    }

    async fn execute(&mut self, sql: &str, args: Vec<SqlParam>) -> Result<u64, ProblemDetails> {
        let org = Self::text(&args, 0)?;
        if org != self.org_id.as_str() {
            return Ok(0);
        }
        if sql.starts_with("UPDATE trs_bdds_limit") {
            let id = Self::text(&args, 1)?;
            let lim = self
                .limits
                .get_mut(&id)
                .ok_or_else(|| err("missing limit"))?;
            lim.reserved_minor = Self::int(&args, 2)?;
            lim.consumed_minor = Self::int(&args, 3)?;
            return Ok(1);
        }
        if sql.starts_with("UPDATE trs_budget_counter") {
            let id = Self::text(&args, 1)?;
            let c = self
                .counters
                .get_mut(&id)
                .ok_or_else(|| err("missing counter"))?;
            c.request_reserved_minor = Self::int(&args, 2)?;
            return Ok(1);
        }
        if sql.starts_with("UPDATE trs_payment_request SET state='CANCELLED'") {
            let id = Self::text(&args, 1)?;
            let req = self
                .requests
                .get_mut(&id)
                .ok_or_else(|| err("missing request"))?;
            if req.state == PaymentRequestState::Cancelled {
                return Ok(0);
            }
            req.state = PaymentRequestState::Cancelled;
            req.paid_minor = Self::int(&args, 2)?;
            req.settled_rows_jcs = Self::text(&args, 3)?;
            req.bec_hold = 0;
            return Ok(1);
        }
        if sql.starts_with("INSERT INTO trs_payment_request") {
            let id = Self::text(&args, 1)?;
            let draft = PaymentRequestDraft {
                org_id: self.org_id.clone(),
                id: id.parse().map_err(|_| err("bad pay id"))?,
                limit_id: Self::text(&args, 2)?
                    .parse()
                    .map_err(|_| err("bad limit id"))?,
                payer_account_id: Self::text(&args, 3)?
                    .parse()
                    .map_err(|_| err("bad bnk id"))?,
                payee_id: Self::text(&args, 4)?
                    .parse()
                    .map_err(|_| err("bad pty id"))?,
                initiator: Self::text(&args, 5)?
                    .parse()
                    .map_err(|_| err("bad usr id"))?,
                payee_account: Self::text(&args, 6)?,
                earmarked_contract: None,
                planned_day: BusinessDate::parse(&Self::text(&args, 9)?)
                    .map_err(|e| err(e.to_string()))?,
                statutory_priority_21: Self::int(&args, 10)? as u8,
                priority_bucket: Self::int(&args, 11)? as u8,
                amount: Money::new(
                    Self::int(&args, 12)?,
                    CurrencyCode::parse(&Self::text(&args, 7)?).map_err(|e| err(e.to_string()))?,
                )
                .map_err(|e| err(e.to_string()))?,
            };
            let state = Self::parse_state(&Self::text(&args, 13)?)?;
            let bec_hold = Self::int(&args, 14)?;
            self.requests.insert(
                id,
                ReqRow {
                    draft,
                    state,
                    paid_minor: 0,
                    settled_rows_jcs: "{}".into(),
                    bec_hold,
                },
            );
            return Ok(1);
        }
        if sql.starts_with("INSERT INTO sys_audit_record") {
            self.audit.push(AuditRow {
                org_id: org,
                action: Self::text(&args, 6)?,
                object_id: Self::text(&args, 7)?,
                reason: Self::text(&args, 8)?,
            });
            return Ok(1);
        }
        Err(err(format!("unexpected execute: {sql}")))
    }

    async fn verify_org(&mut self, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        if ctx.org_id != self.org_id {
            return Err(ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "Organization mismatch",
            )
            .with_status(403));
        }
        Ok(())
    }
}

impl TreasurySqlHost for SqlHost {
    fn payer_identifier_scheme(&self) -> &'static str {
        "ru.inn"
    }
    fn bank_ledger_account_sql(&self) -> &'static str {
        "'51'"
    }
    async fn lock_budget(&mut self, org: &str, id: &str) -> Result<(), ProblemDetails> {
        self.locks.push(format!("budget:{org}:{id}"));
        Ok(())
    }
    fn validate_payment_order(
        &self,
        _form: &Value,
    ) -> Result<ValidatedPaymentOrder58n, ProblemDetails> {
        Err(err("unused"))
    }
    fn preflight_payee(
        &self,
        _dir: &Path,
        _ctx: &TenantCtx,
        _payee_id: &PartyId,
        _order: &ValidatedPaymentOrder58n,
        _now: i64,
    ) -> Result<(), ProblemDetails> {
        Err(err("unused"))
    }
    async fn create_payment_order(
        &mut self,
        _ctx: &TenantCtx,
        _body: &str,
    ) -> Result<(), ProblemDetails> {
        Err(err("unused"))
    }
    async fn load_statement_row(
        &mut self,
        _ctx: &TenantCtx,
        _id: &PrefixedUlid,
    ) -> Result<Option<StatementRow>, ProblemDetails> {
        Ok(None)
    }
}

fn human_ctx(org_id: OrgId, actor_kind: ActorKind) -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::from_parts(1, 0, 1),
        org_id,
        actor_id: ActorId::from_parts(1, 0, 1),
        actor_kind,
        session_id: SessionId::from_parts(1, 0, 1),
        active_role_id: "standalone_owner".into(),
        policy_epoch: 7,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

async fn run_cmd(
    host: &mut SqlHost,
    ctx: &TenantCtx,
    key: &str,
    body: &Value,
    enabled: bool,
) -> Result<String, ProblemDetails> {
    let auth = ApprovalContext {
        principal: ctx.actor_id.clone(),
        mode: aifina_authz::SodGovernanceMode::ControlledMatrix,
        engine: aifina_authz::AdaptiveSodEngine::default(),
        prior_step: None,
        payroll_preparers: BTreeMap::new(),
        mfa_verified: true,
        match_threshold: None,
    };
    AUTHORIZATION
        .scope(
            auth,
            REPLACEMENT_ENABLED.scope(enabled, command(host, ctx, key, &body.to_string(), 1000)),
        )
        .await
}

#[tokio::test]
async fn sql_replace_z136_releases_once_replays_blocks_mismatch_and_rolls_back() -> Check {
    assert_eq!(command_ability(REPLACE), Some(APPROVE));
    let org = OrgId::from_parts(1, 0, 1);
    let src_id = PaymentId::from_parts(1, 0, 1);
    let new_id = PaymentId::from_parts(1, 0, 2);
    let lim_id = PrefixedUlid::from_parts("lim", 1, 0, 1)?;
    let payee_new = PartyId::from_parts(1, 0, 2);
    let ctx = human_ctx(org.clone(), ActorKind::Human);
    let mut host = SqlHost::seed(
        org.clone(),
        src_id.clone(),
        &lim_id,
        PaymentRequestState::ApprovedInCalendar,
        2_000_000,
        0,
    )?;

    // Rollback check before any replacement: 503.
    let body = json!({
        "attemptKey": "rep-z136-0001",
        "sourceRequestId": src_id,
        "newRequestId": new_id,
        "expectedRevision": 1,
        "priorApprovalId": "apr_z130_old",
        "newAmount": {"minor": "2100000", "currency": "RUB"},
        "newPayeeId": payee_new,
        "newPayeeAccount": PAYEE_NEW,
        "payeeVerified": false,
        "becQuarantineHold": false,
        "reason": "Change amount and recipient"
    });
    let disabled = run_cmd(&mut host, &ctx, REPLACE, &body, false)
        .await
        .expect_err("rollback blocks new replacement");
    assert_eq!(disabled.status, 503);
    assert_eq!(disabled.code, "aifina.treasury.replacement_disabled");

    // AI actor is denied (Z137).
    let ai_ctx = human_ctx(org.clone(), ActorKind::Ai);
    let ai_err = run_cmd(&mut host, &ai_ctx, REPLACE, &body, true)
        .await
        .expect_err("AI denied");
    assert_eq!(ai_err.status, 403);

    // Execute replacement atomically.
    let raw = run_cmd(&mut host, &ctx, REPLACE, &body, true).await?;
    let resp: Value = serde_json::from_str(&raw)?;
    assert_eq!(resp["replayed"], false);
    assert_eq!(resp["newState"], "BEC_HOLD");
    assert_eq!(resp["releasedAmount"]["minor"], "2000000");
    assert_eq!(
        host.requests[src_id.as_str()].state,
        PaymentRequestState::Cancelled
    );
    assert_eq!(
        host.requests[new_id.as_str()].state,
        PaymentRequestState::BecHold
    );
    assert_eq!(host.requests[new_id.as_str()].bec_hold, 1);
    assert_eq!(host.limits[lim_id.as_str()].reserved_minor, 9_000_000);
    assert_eq!(
        host.counters[lim_id.as_str()].request_reserved_minor,
        9_000_000
    );
    assert!(host.locks.iter().any(|l| l == &format!("{org}:{src_id}")));
    assert!(
        host.locks
            .iter()
            .any(|l| l == &format!("budget:{org}:{lim_id}"))
    );

    // Re-approving the cancelled source request is rejected.
    let approve_old = json!({"id": src_id, "amount": {"minor": "2000000", "currency": "RUB"}, "bankAccount": PAYEE_OLD, "resourceId": src_id});
    assert!(
        run_cmd(&mut host, &ctx, APPROVE, &approve_old, true)
            .await
            .is_err()
    );

    // Replay with identical key+payload returns replayed:true even during rollback, with zero extra release.
    let replay_raw = run_cmd(&mut host, &ctx, REPLACE, &body, false).await?;
    let replay: Value = serde_json::from_str(&replay_raw)?;
    assert_eq!(replay["replayed"], true);
    assert_eq!(host.limits[lim_id.as_str()].reserved_minor, 9_000_000);
    assert_eq!(
        host.counters[lim_id.as_str()].request_reserved_minor,
        9_000_000
    );

    // Same key with changed body -> 409 payload_mismatch.
    let mut mutated = body.clone();
    mutated["newAmount"] = json!({"minor": "2200000", "currency": "RUB"});
    let mismatch = run_cmd(&mut host, &ctx, REPLACE, &mutated, true)
        .await
        .expect_err("payload mismatch");
    assert_eq!(mismatch.status, 409);
    assert_eq!(mismatch.code, "aifina.idempotency.payload_mismatch");

    // Rollback preserves lineage read from sys_audit_record.
    let lineage = lineage_for_source(&mut host, &ctx, &src_id)
        .await?
        .ok_or("lineage missing")?;
    assert_eq!(lineage["newRequestId"], new_id.as_str());
    assert_eq!(lineage["invalidatedApprovalId"], "apr_z130_old");
    Ok(())
}

#[tokio::test]
async fn sql_replace_z137_blocks_in_flight_order_and_partial_payment() -> Check {
    let org = OrgId::from_parts(1, 0, 1);
    let src_id = PaymentId::from_parts(1, 0, 10);
    let new_id = PaymentId::from_parts(1, 0, 11);
    let lim_id = PrefixedUlid::from_parts("lim", 1, 0, 10)?;
    let ctx = human_ctx(org.clone(), ActorKind::Human);
    let body = json!({
        "attemptKey": "rep-z137-0001",
        "sourceRequestId": src_id,
        "newRequestId": new_id,
        "expectedRevision": 1,
        "priorApprovalId": "apr_z134",
        "newAmount": {"minor": "2000000", "currency": "RUB"},
        "newPayeeId": PartyId::from_parts(1, 0, 1),
        "newPayeeAccount": PAYEE_OLD,
        "payeeVerified": true,
        "becQuarantineHold": false,
        "reason": "Replace during transmission"
    });

    // Exported/in-flight order blocks replacement (409).
    let mut host = SqlHost::seed(
        org.clone(),
        src_id.clone(),
        &lim_id,
        PaymentRequestState::ApprovedInCalendar,
        2_000_000,
        0,
    )?;
    host.orders
        .insert(src_id.to_string(), "EXPORTED_FOR_HUMAN_SIGN_IN_BANK");
    let err_inflight = run_cmd(&mut host, &ctx, REPLACE, &body, true)
        .await
        .expect_err("in-flight order must block replacement");
    assert_eq!(err_inflight.status, 409);
    assert_eq!(err_inflight.code, "aifina.treasury.transmission_in_flight");
    assert_eq!(
        host.requests[src_id.as_str()].state,
        PaymentRequestState::ApprovedInCalendar
    );
    assert_eq!(host.limits[lim_id.as_str()].reserved_minor, 11_000_000);

    // Partially paid request preserves settled fact and requires manual remainder review (409).
    let mut partial = SqlHost::seed(
        org,
        src_id.clone(),
        &lim_id,
        PaymentRequestState::PartiallyPaid,
        2_000_000,
        500_000,
    )?;
    let settled_tx = PrefixedUlid::from_parts("txn", 1, 0, 1)?;
    partial
        .requests
        .get_mut(src_id.as_str())
        .ok_or("missing partial req")?
        .settled_rows_jcs = json!({
        settled_tx.to_string(): {"minor": "500000", "currency": "RUB"}
    })
    .to_string();
    let err_partial = run_cmd(&mut partial, &ctx, REPLACE, &body, true)
        .await
        .expect_err("partial payment must block replacement");
    assert_eq!(err_partial.status, 409);
    assert_eq!(
        err_partial.code,
        "aifina.treasury.partial_payment_requires_review"
    );
    assert_eq!(partial.requests[src_id.as_str()].paid_minor, 500_000);
    assert_eq!(partial.limits[lim_id.as_str()].reserved_minor, 11_000_000);
    Ok(())
}
