//! Payment requests and their immutable unsigned instructions in the caller's writer transaction.
mod budget;
mod budget_plan_fact;
mod budget_publish;
mod deferral;
mod deferral_decision;
mod deferral_guards;
mod escalation;
mod lifecycle;
mod projection;
mod replacement;

use super::helpers::{encode, inaccessible, invalid, query_text_rows};
use super::treasury_shield::mismatch;
use crate::{
    bdds_guard::Reservation,
    dedup::StatementRow,
    payment_request::{PaymentRequestDraft, PaymentRequestService, PaymentRequestState},
};
use aifina_authz::{
    AdaptiveSodEngine, SodAuditRecord, SodAuditSink, SodExecutionContext, SodGovernanceMode,
};
use aifina_core::{ActorId, Money, PartyId, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{DualDbSqlTx, ValidatedPaymentOrder58n};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

/// Create a budgeted request.
pub const CREATE: &str = "treasury.payment_request.create";
/// Approve and materialize an unsigned local order.
pub const APPROVE: &str = "treasury.payment_request.approve";
/// Release the unpaid reservation.
pub const CANCEL: &str = "treasury.payment_request.cancel";
/// Allocate a settled statement debit.
pub const SETTLE: &str = "treasury.payment_request.settle";
/// Collect admitted local draft orders for a single payer.
pub const BATCH: &str = "treasury.batch_build_payment_orders";
/// Set the ceiling of a budget line.
pub const MANAGE: &str = "treasury.bdds_limit.manage";
/// Publish a new immutable budget revision with optimistic concurrency and idempotency.
pub const PUBLISH: &str = "treasury.bdds_limit.publish";
/// Calendar projection in day, organization and account order.
pub const CALENDAR: &str = "treasury.calendar";
/// Approval queue and decision history projection (includes DRAFT, BEC_HOLD, ESCALATED_CFO).
pub const APPROVAL_QUEUE: &str = "treasury.approval_queue";
/// Immutable facts for the approval authorization barrier.
pub const BINDING: &str = "treasury.payment_request.binding";
/// Budget commitments and expenditure.
pub const LIMITS: &str = "treasury.bdds_limits";
/// Budget revision history, split counters, operation log, and period plan-vs-fact.
pub const HISTORY: &str = "treasury.bdds_limit.history";
/// Read-only plan-vs-fact variance on a selected revision and organization-timezone date.
pub const PLAN_FACT: &str = "treasury.bdds_limit.plan_fact";
/// Capability shared by the calendar and budget projections.
pub const READ: &str = "treasury.calendar.read";

/// Host operations supplied by the bank runtime on top of [`DualDbSqlTx`].
pub trait TreasurySqlHost: DualDbSqlTx {
    /// Party identifier scheme that names the payer on a payment order (one payer per batch).
    fn payer_identifier_scheme(&self) -> &'static str;
    /// SQL expression resolving the configured bank-to-ledger account within an organization.
    fn bank_ledger_account_sql(&self) -> &'static str;
    /// Lock the budget before reading or changing its commitments.
    fn lock_budget(
        &mut self,
        org: &str,
        id: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send;
    /// Return whether the optional forward-migrated `trs_budget_counter` table is installed.
    fn has_budget_counter_table(
        &mut self,
    ) -> impl Future<Output = Result<bool, ProblemDetails>> + Send {
        std::future::ready(Ok(true))
    }
    /// Validate a 58n payment order JSON form.
    fn validate_payment_order(
        &self,
        form: &Value,
    ) -> Result<ValidatedPaymentOrder58n, ProblemDetails>;
    /// Run payee preflight checks against the configured registry directory.
    fn preflight_payee(
        &self,
        dir: &Path,
        ctx: &TenantCtx,
        payee_id: &PartyId,
        order: &ValidatedPaymentOrder58n,
        now: i64,
    ) -> Result<(), ProblemDetails>;
    /// Persist a new local unsigned payment order draft.
    fn create_payment_order(
        &mut self,
        ctx: &TenantCtx,
        body: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send;
    /// Load a single statement row by ID for settlement allocation.
    fn load_statement_row(
        &mut self,
        ctx: &TenantCtx,
        id: &PrefixedUlid,
    ) -> impl Future<Output = Result<Option<StatementRow>, ProblemDetails>> + Send;
}

/// Authorization facts resolved by the server before entering its tenant transaction.
pub struct ApprovalContext {
    /// Physical person resolved from the verified session.
    pub principal: ActorId,
    /// Organization's governance mode.
    pub mode: SodGovernanceMode,
    /// Snapshot of the verified account latches and prior steps.
    pub engine: AdaptiveSodEngine,
    /// Prior warehouse or primary-document step bound to this request.
    pub prior_step: Option<(String, String)>,
    /// Verified payroll preparation steps for the selected batch.
    pub payroll_preparers: BTreeMap<String, ActorId>,
    /// MFA verified by the authorization boundary.
    pub mfa_verified: bool,
    /// Organization's three-way-match threshold.
    pub match_threshold: Option<i64>,
}

tokio::task_local! {
    /// Server authorization context. Never deserialized from a request.
    pub static AUTHORIZATION: ApprovalContext;
}

tokio::task_local! {
    /// Trusted payee evidence location configured by the bank runtime.
    pub static PREFLIGHT_DIR: std::path::PathBuf;
}

/// Resolve the capability required for a treasury request command.
pub fn command_ability(key: &str) -> Option<&'static str> {
    match key {
        CREATE => Some(CREATE),
        APPROVE => Some(APPROVE),
        MANAGE | PUBLISH => Some(MANAGE),
        CANCEL | REPLACE | ESCALATION_REJECT | ESCALATION_REREVIEW | ESCALATION_CANCEL_REPLACE => {
            Some(APPROVE)
        }
        SETTLE => Some("bank.statement.post"),
        BATCH => Some("bank.draft.create"),
        DEFERRAL_REQUEST | DEFERRAL_DECIDE => Some(READ),
        _ => None,
    }
}

fn identity(ctx: &TenantCtx) -> Result<ActorId, ProblemDetails> {
    AUTHORIZATION
        .try_with(|a| a.principal.clone())
        .or_else(|_| {
            if ctx.active_role_id == "standalone_owner" {
                Ok(ctx.actor_id.clone())
            } else {
                Err(inaccessible())
            }
        })
}

/// Execute a treasury request, budget, or batch command inside the active transaction.
pub async fn command(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    match key {
        CANCEL | SETTLE => lifecycle::apply(db, ctx, key, raw, now).await,
        REPLACE => replacement::replace(db, ctx, raw, now).await,
        ESCALATION_REJECT | ESCALATION_REREVIEW | ESCALATION_CANCEL_REPLACE => {
            escalation::apply(db, ctx, key, raw, now).await
        }
        BATCH => lifecycle::batch(db, ctx, raw, now).await,
        MANAGE => budget::manage(db, ctx, raw).await,
        PUBLISH => budget_publish::publish(db, ctx, raw, now).await,
        DEFERRAL_REQUEST => deferral::request(db, ctx, raw, now).await,
        DEFERRAL_DECIDE => deferral_decision::decide(db, ctx, raw, now).await,
        CREATE => create(db, ctx, raw, now).await,
        APPROVE => approve(db, ctx, raw, now).await,
        _ => Err(invalid("Unknown treasury operation")),
    }
}

fn preflight(
    db: &impl TreasurySqlHost,
    ctx: &TenantCtx,
    draft: &PaymentRequestDraft,
    form: &Value,
    now: i64,
) -> Result<bool, ProblemDetails> {
    let order = db.validate_payment_order(form)?;
    if order.order_id.as_str() != draft.id.as_str()
        || order.amount != draft.amount
        || order.payee_account20 != draft.payee_account
        || order.document_date != draft.planned_day
        || order.priority_58n != draft.statutory_priority_21
    {
        return Err(mismatch(draft, "Payment form does not match the request"));
    }
    let dir = PREFLIGHT_DIR
        .try_with(Clone::clone)
        .ok()
        .or_else(|| std::env::var_os("AIFINA_BANK_PREFLIGHT_DIR").map(Into::into))
        .ok_or_else(|| invalid("Payee registry unavailable"))?;
    match db.preflight_payee(&dir, ctx, &draft.payee_id, &order, now) {
        Ok(()) => Ok(false),
        Err(e) if aifina_core::is_problem_code(&e.code, "aifina.bank.bec_account_quarantined") => {
            Ok(true)
        }
        Err(e) => Err(e),
    }
}

async fn create(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let principal = identity(ctx)?;
    let mut body: Value = serde_json::from_str(raw).map_err(invalid)?;
    let obj = body
        .as_object_mut()
        .ok_or_else(|| invalid("Expected payment request"))?;
    let mut form = obj.remove("form");
    if let Some(op) = obj.remove("operation")
        && op != "create"
    {
        return Err(invalid("Command operation mismatch"));
    }
    obj.entry("orgId").or_insert(json!(ctx.org_id));
    obj.entry("initiator").or_insert(json!(principal));
    let d: PaymentRequestDraft = serde_json::from_value(body).map_err(invalid)?;
    let req = PaymentRequestService::new(d, &ctx.org_id, &principal, false)?;
    let d = req.draft();
    let line = budget::locked(db, ctx, d.limit_id.as_str()).await?;
    let line_field = |k| super::helpers::field(&line, k);
    if line_field("currency_code")? != d.amount.currency.as_str()
        || !d
            .planned_day
            .to_string()
            .starts_with(line_field("period_month")?)
    {
        return Err(invalid("Payment date or currency outside budget line"));
    }
    let gl_expr = db.bank_ledger_account_sql();
    super::treasury_shield::request(db, ctx, gl_expr, d, form.as_mut()).await?;
    let is_held = match &form {
        Some(f) => preflight(db, ctx, d, f, now)?,
        None => true,
    };
    let status = if is_held { "BEC_HOLD" } else { "DRAFT" };
    let org = ctx.org_id.as_str();
    let sql = "INSERT INTO trs_payment_request (org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,earmarked_contract,planned_day,statutory_priority_21,priority_bucket,amount_minor,paid_minor,state,bec_quarantine_hold)
        SELECT $1,$2,$3,b.id,p.id,$6,$7,$8,nullif($9,''),$10,$11,$12,$13,0,$14,$15
        FROM bnk_account b JOIN party_party p ON p.org_id=b.org_id WHERE b.org_id=$1 AND b.id=$4 AND p.id=$5 AND b.currency_code=$8 AND p.is_active";
    let args = vec![
        org.into(),
        d.id.as_str().into(),
        d.limit_id.as_str().into(),
        d.payer_account_id.as_str().into(),
        d.payee_id.as_str().into(),
        principal.as_str().into(),
        d.payee_account.as_str().into(),
        d.amount.currency.as_str().into(),
        d.earmarked_contract
            .as_ref()
            .map_or("", PrefixedUlid::as_str)
            .into(),
        d.planned_day.to_string().into(),
        i64::from(d.statutory_priority_21).into(),
        i64::from(d.priority_bucket).into(),
        d.amount.minor.into(),
        status.into(),
        i64::from(is_held).into(),
    ];
    if db.execute(sql, args).await? != 1 {
        return Err(inaccessible());
    }
    if let Some(f) = form {
        db.execute(
            "INSERT INTO trs_payment_instruction(org_id,id,form_jcs) VALUES ($1,$2,$3)",
            vec![org.into(), d.id.as_str().into(), encode(&f)?.into()],
        )
        .await?;
    }
    encode(&json!({"aggregateId":d.id,"status":status}))
}

#[derive(Default)]
struct Audit(Vec<SodAuditRecord>);
impl SodAuditSink for Audit {
    fn record_in_tx(&mut self, entry: SodAuditRecord) -> Result<(), ProblemDetails> {
        self.0.push(entry);
        Ok(())
    }
}

async fn governance(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    sod: &mut SodExecutionContext,
) -> Result<AdaptiveSodEngine, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let engine = AUTHORIZATION.try_with(|a| {
        sod.mode = Some(a.mode);
        sod.solo_mfa_verified = a.mfa_verified;
        if let Some((person, step)) = &a.prior_step {
            sod.prior_step_principal_id = Some(person.clone());
            sod.prior_step_ability = Some(step.clone());
        }
        sod.three_way_match_limit_minor = a.match_threshold;
        a.engine.clone()
    });
    Ok(match engine {
        Ok(engine) => engine,
        Err(_) => {
            let mode = query_text_rows(
                db,
                "SELECT value AS mode FROM org_setting WHERE org_id=$1 AND key='authz.governance_mode'",
                vec![org.into()],
            )
            .await?
            .pop()
            .unwrap_or_default();
            sod.mode = Some(match mode.get("mode").map(String::as_str) {
                Some("SOLO_FASTTRACK") => SodGovernanceMode::SoloFasttrack,
                None | Some("CONTROLLED_MATRIX") => SodGovernanceMode::ControlledMatrix,
                _ => return Err(invalid("Invalid organization governance mode")),
            });
            AdaptiveSodEngine::default()
        }
    })
}

async fn persist_audit(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    audit: Audit,
    now: i64,
) -> Result<(), ProblemDetails> {
    let org = ctx.org_id.as_str();
    for event in audit.0 {
        db.execute(
            "INSERT INTO sys_audit_record(org_id,id,created_at,actor_kind,actor_id,initiator_user_id,action,object_type,object_id,reason,correlation_id) VALUES($1,$2,$3,$4,$5,$6,$7,'trs_payment_request',$8,$9,$10)",
            vec![
                org.into(),
                PrefixedUlid::generate("aud").map_err(invalid)?.to_string().into(),
                now.into(),
                encode(&ctx.actor_kind)?.trim_matches('"').into(),
                ctx.actor_id.as_str().into(),
                event.principal_id.into(),
                event.action.into(),
                event.object_id.into(),
                event.reason.into(),
                ctx.correlation_id.as_str().into(),
            ],
        )
        .await?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Approval {
    id: PaymentId,
    form: Option<Value>,
    amount: Option<Money>,
    bank_account: Option<String>,
    resource_id: Option<String>,
    budget_revision_no: Option<i64>,
}

async fn approve(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let input: Approval = serde_json::from_str(raw).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    let id = input.id.as_str();
    let keys = || vec![org.into(), id.into()];
    let (pending, mut budget, saved_form) = lifecycle::load(db, ctx, &input.id).await?;
    let previous_status = pending.state();
    if !matches!(
        previous_status,
        PaymentRequestState::Draft
            | PaymentRequestState::BecHold
            | PaymentRequestState::EscalatedCfo
    ) {
        return Err(invalid("Payment is no longer pending"));
    }
    let d = pending.draft().clone();
    let principal = identity(ctx)?;
    let binding_mismatch = if ctx.active_role_id == "standalone_owner" {
        input.amount.is_some_and(|a| a != d.amount)
            || input
                .bank_account
                .as_deref()
                .is_some_and(|a| a != d.payee_account)
            || input.resource_id.as_deref().is_some_and(|r| r != id)
    } else {
        input.amount != Some(d.amount)
            || input.bank_account.as_deref() != Some(&d.payee_account)
            || input.resource_id.as_deref() != Some(id)
    };
    if binding_mismatch {
        return Err(invalid("Approval binding must match stored payment"));
    }
    let (reserved_before, _) = budget.balances();
    let (available_before, over_amount) = budget.available_and_overrun(d.amount)?;
    let needs_counter_check =
        input.budget_revision_no.is_some() || previous_status == PaymentRequestState::EscalatedCfo;
    if needs_counter_check {
        if !db.has_budget_counter_table().await? {
            if input.budget_revision_no.is_some() {
                return Err(ProblemDetails::from_code(
                    "aifina.treasury.budget_revision_conflict",
                    "Versioned budget counter table is not installed",
                )
                .with_status(409));
            }
        } else {
            let rev_row = super::helpers::optional_row(
                db,
                "SELECT CAST(active_revision_no AS TEXT) AS active_revision_no, split_status
                 FROM trs_budget_counter WHERE org_id=$1 AND id=$2",
                vec![org.into(), d.limit_id.as_str().into()],
            )
            .await?
            .map(|r| r.to_text_map());
            if let Some(expected_rev) = input.budget_revision_no {
                let rev_row = rev_row.ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.treasury.budget_revision_conflict",
                        "Versioned budget counter is missing for the requested revision",
                    )
                    .with_status(409)
                })?;
                if rev_row.get("split_status").map(String::as_str) == Some("UNSPLIT_LEGACY_HOLD") {
                    return Err(ProblemDetails::from_code(
                        "aifina.treasury.budget_unsplit_legacy_hold",
                        "Budget line has unsplit legacy reserve and cannot accept new approvals",
                    )
                    .with_status(409));
                }
                let active_rev = rev_row
                    .get("active_revision_no")
                    .and_then(|s| s.parse::<i64>().ok());
                if active_rev != Some(expected_rev) {
                    return Err(ProblemDetails::from_code(
                        "aifina.treasury.budget_revision_conflict",
                        "Approval references a stale budget revision",
                    )
                    .with_status(409));
                }
            } else if previous_status == PaymentRequestState::EscalatedCfo
                && rev_row
                    .as_ref()
                    .and_then(|r| r.get("active_revision_no"))
                    .is_some()
            {
                return Err(ProblemDetails::from_code(
                    "aifina.treasury.budget_revision_conflict",
                    "Escalated approval must pin budgetRevisionNo",
                )
                .with_status(409));
            }
        }
    }
    let mut form = if let Some(saved) = saved_form.as_deref() {
        let saved = serde_json::from_str(saved).map_err(invalid)?;
        if input.form.as_ref().is_some_and(|f| f != &saved) {
            return Err(mismatch(&d, "Payment form is immutable"));
        }
        saved
    } else {
        input
            .form
            .ok_or_else(|| invalid("Missing payment instruction"))?
    };
    let gl_expr = db.bank_ledger_account_sql();
    super::treasury_shield::request(db, ctx, gl_expr, &d, Some(&mut form)).await?;
    projection::check_funding_account(db, ctx, &d).await?;
    let held = preflight(db, ctx, &d, &form, now)?;
    if held {
        db.execute(
            "UPDATE trs_payment_request SET state='BEC_HOLD',bec_quarantine_hold=1 WHERE org_id=$1 AND id=$2 AND state IN ('DRAFT','BEC_HOLD','ESCALATED_CFO')",
            keys(),
        )
        .await?;
        let zero = Money::new(0, d.amount.currency).map_err(invalid)?;
        return encode(&json!({
            "aggregateId": id,
            "status": "BEC_HOLD",
            "reason": "bec_account_quarantined",
            "reservedDelta": zero,
            "reservedAfter": reserved_before,
            "order": Value::Null,
            "payment": "unconfirmed"
        }));
    }
    let mut sod = SodExecutionContext::new(
        ctx.org_id.clone(),
        principal.to_string(),
        APPROVE,
        "trs_payment_request",
        id,
        now / 1000,
    );
    let mut engine = governance(db, ctx, &mut sod).await?;
    let mut request =
        PaymentRequestService::restore(d, PaymentRequestState::Draft, BTreeMap::new())?;
    let mut audit = Audit::default();
    let result = request.approve(&mut budget, &mut engine, &sod, None, &mut audit)?;
    persist_audit(db, ctx, audit, now).await?;
    let state = json!(request.state());
    let status = state.as_str().ok_or_else(|| invalid("Invalid state"))?;
    let sql = "UPDATE trs_payment_request SET state=$3,bec_quarantine_hold=0 WHERE org_id=$1 AND id=$2 AND state IN ('DRAFT','BEC_HOLD','ESCALATED_CFO')";
    if db
        .execute(sql, vec![org.into(), id.into(), status.into()])
        .await?
        != 1
    {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.payment_state_conflict",
            "Payment request state changed concurrently",
        )
        .with_status(409));
    }
    let (reserved_after, _) = budget.balances();
    if result != Reservation::EscalatedCfo {
        if saved_form.is_none() {
            db.execute(
                "INSERT INTO trs_payment_instruction(org_id,id,form_jcs) VALUES($1,$2,$3)",
                vec![org.into(), id.into(), encode(&form)?.into()],
            )
            .await?;
        }
        let d = request.draft();
        let body =
            encode(&json!({"form":form,"accountId":d.payer_account_id,"payeePartyId":d.payee_id}))?;
        db.create_payment_order(ctx, &body).await?;
        if db
            .execute(
                "UPDATE trs_bdds_limit SET reserved_minor=$3 WHERE org_id=$1 AND id=$2",
                vec![
                    org.into(),
                    request.draft().limit_id.as_str().into(),
                    reserved_after.minor.into(),
                ],
            )
            .await?
            != 1
        {
            return Err(inaccessible());
        }
    }
    let signalled = result == Reservation::Signalled;
    let escalated = result == Reservation::EscalatedCfo;
    encode(&json!({
        "aggregateId": id,
        "status": state,
        "previousStatus": previous_status,
        "budgetRevisionNo": input.budget_revision_no,
        "overBudget": signalled,
        "availableBefore": available_before,
        "overAmount": over_amount,
        "reservedBefore": reserved_before,
        "reservedAfter": reserved_after,
        "warning": if signalled { Some("budget_overrun_signalled") } else { None },
        "nextApproverRole": if escalated { Some("cfo") } else { None },
        "order": if escalated { json!(null) } else { json!("draft") },
        "payment": "unconfirmed"
    }))
}

pub use budget_plan_fact::{FactBasis, VarianceSign, org_local_date_and_month};
pub use budget_publish::{SUPPORTED_BUDGET_SCHEMA_VERSION, plan_fact_for_period};
pub use deferral::{
    DEFERRAL_ATTEMPT_KEY_PREFIX, DEFERRAL_AUTHORIZATION, DEFERRAL_GRANT_KEY_PREFIX,
    DEFERRAL_LOOKUP, DEFERRAL_REQUEST, DeferralAccessContext,
};
pub use deferral_decision::{
    DEFERRAL_DECIDE, DEFERRAL_HISTORY_KEY_PREFIX, DEFERRAL_POLICY_KEY_PREFIX,
};
pub use escalation::{ESCALATION_CANCEL_REPLACE, ESCALATION_REJECT, ESCALATION_REREVIEW};
pub use projection::{approval_queue, query};
pub use replacement::{REPLACE, REPLACEMENT_ENABLED, lineage_for_source};
