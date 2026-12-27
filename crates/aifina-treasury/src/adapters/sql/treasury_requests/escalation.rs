//! SQL CommandBus adapter wiring [`EscalationService`] into `treasury_requests::command` (B41).
use super::super::helpers::{encode, field, inaccessible, invalid, optional_row, query_text_rows};
use super::{Audit, TreasurySqlHost, identity, lifecycle, persist_audit, preflight};
use crate::{
    escalation_decision::{
        EscalationOutcome, EscalationService, HoldReason, ReReviewRequest, require_authorized_role,
    },
    payment_request::PaymentRequestState,
};
use aifina_authz::SodAuditRecord;
use aifina_core::{
    Money, PartyId, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx, jcs_sha256_hex,
};
use aifina_ports::DualDbSqlTx;
use serde::Deserialize;
use serde_json::{Value, json};

/// Reject an escalated or held payment request with a mandatory reason and zero reserve change.
pub const ESCALATION_REJECT: &str = "treasury.payment_request.reject_escalation";
/// Re-review a waiting escalation against an explicitly pinned budget revision and fresh BEC check.
pub const ESCALATION_REREVIEW: &str = "treasury.payment_request.re_review";
/// Cancel an existing request (releasing reserve once) and open a linked replacement request.
pub const ESCALATION_CANCEL_REPLACE: &str = "treasury.payment_request.cancel_and_replace";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RejectInput {
    id: PaymentId,
    attempt_key: String,
    reason: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReReviewInput {
    id: PaymentId,
    attempt_key: String,
    budget_revision_no: i64,
    amount: Money,
    payee_account: String,
    form: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CancelReplaceInput {
    id: PaymentId,
    new_request_id: PaymentId,
    attempt_key: String,
    new_amount: Money,
    #[serde(default)]
    new_payee_id: Option<PartyId>,
    new_payee_account: String,
    #[serde(default)]
    bec_verified: bool,
}

fn state_conflict(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.treasury.escalation_state_conflict", detail).with_status(409)
}

async fn find_attempt(
    db: &mut impl DualDbSqlTx,
    org: &str,
    action: &str,
    attempt_key: &str,
) -> Result<Option<(String, Value)>, ProblemDetails> {
    let needle = encode(&attempt_key)?;
    let rows = query_text_rows(
        db,
        "SELECT reason FROM sys_audit_record WHERE org_id=$1 AND action=$2 AND replace(reason,$3,'')<>reason",
        vec![org.into(), action.into(), needle.into()],
    )
    .await?;
    for row in rows {
        if let Ok(parsed) = serde_json::from_str::<Value>(field(&row, "reason")?)
            && parsed["attemptKey"].as_str() == Some(attempt_key)
        {
            let digest = parsed["intentDigest"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            return Ok(Some((digest, parsed)));
        }
    }
    Ok(None)
}

fn check_attempt_replay(
    existing: Option<(String, Value)>,
    digest: &str,
) -> Result<Option<String>, ProblemDetails> {
    let Some((saved_digest, mut body)) = existing else {
        return Ok(None);
    };
    if saved_digest != digest {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.payload_mismatch",
            "Attempt key was already used with a different escalation payload",
        )
        .with_status(409));
    }
    if let Some(obj) = body.as_object_mut() {
        obj.insert("replayed".to_owned(), json!(true));
    }
    Ok(Some(encode(&body)?))
}

async fn record_audit(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    principal: &aifina_core::ActorId,
    action: &str,
    object_id: &str,
    receipt: &Value,
    now: i64,
) -> Result<(), ProblemDetails> {
    let mut audit = Audit::default();
    audit.0.push(SodAuditRecord {
        org_id: ctx.org_id.clone(),
        principal_id: principal.to_string(),
        action: action.to_owned(),
        severity: "info".to_owned(),
        rule_code: "ESCALATION_DECISION".to_owned(),
        object_id: object_id.to_owned(),
        reason: encode(receipt)?,
    });
    persist_audit(db, ctx, audit, now).await
}

async fn load_active_revision(
    db: &mut impl TreasurySqlHost,
    org: &str,
    limit_id: &str,
) -> Result<Option<i64>, ProblemDetails> {
    if !db.has_budget_counter_table().await? {
        return Ok(None);
    }
    let Some(row) = optional_row(
        db,
        "SELECT CAST(active_revision_no AS TEXT) AS active_revision_no, split_status
         FROM trs_budget_counter WHERE org_id=$1 AND id=$2",
        vec![org.into(), limit_id.into()],
    )
    .await?
    .map(|r| r.to_text_map()) else {
        return Ok(None);
    };
    if row.get("split_status").map(String::as_str) == Some("UNSPLIT_LEGACY_HOLD") {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.budget_unsplit_legacy_hold",
            "Budget line has unsplit legacy reserve and cannot accept escalation decisions",
        )
        .with_status(409));
    }
    Ok(row
        .get("active_revision_no")
        .and_then(|s| s.parse::<i64>().ok()))
}

async fn sync_counter_reserve(
    db: &mut impl TreasurySqlHost,
    org: &str,
    limit_id: &str,
    next_reserved_minor: i64,
    now: i64,
) -> Result<(), ProblemDetails> {
    if !db.has_budget_counter_table().await? {
        return Ok(());
    }
    let Some(row) = optional_row(
        db,
        "SELECT split_status FROM trs_budget_counter WHERE org_id=$1 AND id=$2",
        vec![org.into(), limit_id.into()],
    )
    .await?
    .map(|r| r.to_text_map()) else {
        return Ok(());
    };
    if row.get("split_status").map(String::as_str) == Some("VERIFIED") {
        db.execute(
            "UPDATE trs_budget_counter SET request_reserved_minor=$3, updated_at_ms=$4 WHERE org_id=$1 AND id=$2",
            vec![org.into(), limit_id.into(), next_reserved_minor.into(), now.into()],
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn apply(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    require_authorized_role(&ctx.active_role_id)?;
    let principal = identity(ctx)?;
    match key {
        ESCALATION_REJECT => reject(db, ctx, &principal, raw, now).await,
        ESCALATION_REREVIEW => re_review(db, ctx, &principal, raw, now).await,
        ESCALATION_CANCEL_REPLACE => cancel_replace(db, ctx, &principal, raw, now).await,
        _ => Err(invalid("Unknown escalation operation")),
    }
}

async fn reject(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    principal: &aifina_core::ActorId,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let input: RejectInput = serde_json::from_str(raw).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    let id = input.id.as_str();
    let digest = jcs_sha256_hex(&json!({
        "op": ESCALATION_REJECT,
        "id": input.id,
        "reason": input.reason.trim(),
    }))
    .map_err(invalid)?;
    db.lock_entity(org, id).await?;
    if let Some(replayed) = check_attempt_replay(
        find_attempt(db, org, ESCALATION_REJECT, &input.attempt_key).await?,
        &digest,
    )? {
        return Ok(replayed);
    }
    let (pending, budget, _) = lifecycle::load(db, ctx, &input.id).await?;
    let hold_reason = match pending.state() {
        PaymentRequestState::EscalatedCfo => HoldReason::BudgetLimitExceeded,
        PaymentRequestState::BecHold => HoldReason::BecAccountQuarantined,
        _ => {
            return Err(state_conflict(
                "Only waiting or held escalations may be rejected",
            ));
        }
    };
    let d = pending.draft();
    let (_, overrun) = budget.available_and_overrun(d.amount)?;
    let active_rev = load_active_revision(db, org, d.limit_id.as_str())
        .await?
        .unwrap_or(1);
    let mut svc = EscalationService::default();
    svc.record_initial_stop(
        d.id.clone(),
        d.initiator.clone(),
        d.amount,
        &d.payee_account,
        hold_reason,
        active_rev,
        overrun,
        ctx.policy_epoch,
        format!("init:{}", input.attempt_key),
        &digest,
    )?;
    let ev = svc.reject_with_reason(
        &d.id,
        &input.attempt_key,
        &digest,
        principal.clone(),
        &ctx.active_role_id,
        ctx.policy_epoch,
        &input.reason,
    )?;
    if db
        .execute(
            "UPDATE trs_payment_request SET state='CANCELLED', bec_quarantine_hold=0 WHERE org_id=$1 AND id=$2 AND state IN ('ESCALATED_CFO','BEC_HOLD')",
            vec![org.into(), id.into()],
        )
        .await?
        != 1
    {
        return Err(state_conflict("Payment request state changed concurrently"));
    }
    let (reserved_after, _) = budget.balances();
    let receipt = json!({
        "aggregateId": input.id,
        "attemptKey": input.attempt_key,
        "intentDigest": digest,
        "status": "CANCELLED",
        "outcome": ev.outcome,
        "reason": ev.reason,
        "reservedDelta": ev.reserved_delta,
        "reservedAfter": reserved_after,
        "budgetRevisionNo": ev.budget_revision_no,
        "order": Value::Null,
        "payment": "unconfirmed",
        "replayed": false,
    });
    record_audit(db, ctx, principal, ESCALATION_REJECT, id, &receipt, now).await?;
    encode(&receipt)
}

async fn re_review(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    principal: &aifina_core::ActorId,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let input: ReReviewInput = serde_json::from_str(raw).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    let id = input.id.as_str();
    let digest = jcs_sha256_hex(&json!({
        "op": ESCALATION_REREVIEW,
        "id": input.id,
        "budgetRevisionNo": input.budget_revision_no,
        "amount": input.amount,
        "payeeAccount": input.payee_account.trim(),
    }))
    .map_err(invalid)?;
    db.lock_entity(org, id).await?;
    if let Some(replayed) = check_attempt_replay(
        find_attempt(db, org, ESCALATION_REREVIEW, &input.attempt_key).await?,
        &digest,
    )? {
        return Ok(replayed);
    }
    let (pending, mut budget, saved_form) = lifecycle::load(db, ctx, &input.id).await?;
    let hold_reason = match pending.state() {
        PaymentRequestState::EscalatedCfo => HoldReason::BudgetLimitExceeded,
        PaymentRequestState::BecHold => HoldReason::BecAccountQuarantined,
        _ => return Err(state_conflict("Request is not waiting for CFO re-review")),
    };
    let d = pending.draft().clone();
    let active_rev = load_active_revision(db, org, d.limit_id.as_str())
        .await?
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.treasury.budget_revision_conflict",
                "Active budget revision is missing for re-review",
            )
            .with_status(409)
        })?;
    let form: Option<Value> = match saved_form.as_deref() {
        Some(saved) => Some(serde_json::from_str(saved).map_err(invalid)?),
        None => input.form,
    };
    let bec_verified = if hold_reason == HoldReason::BecAccountQuarantined {
        false
    } else if let Some(ref f) = form {
        !preflight(db, ctx, &d, f, now)?
    } else {
        false
    };
    let (_, overrun_before) = budget.available_and_overrun(d.amount)?;
    let mut svc = EscalationService::default();
    svc.record_initial_stop(
        d.id.clone(),
        d.initiator.clone(),
        d.amount,
        &d.payee_account,
        hold_reason,
        active_rev,
        overrun_before,
        ctx.policy_epoch,
        format!("init:{}", input.attempt_key),
        &digest,
    )?;
    let ev = svc.re_review(
        &mut budget,
        ReReviewRequest {
            request_id: d.id.clone(),
            attempt_key: input.attempt_key.clone(),
            intent_digest: digest.clone(),
            actor_id: principal.clone(),
            actor_role: ctx.active_role_id.clone(),
            policy_epoch: ctx.policy_epoch,
            expected_budget_revision_no: input.budget_revision_no,
            active_budget_revision_no: active_rev,
            request_amount: input.amount,
            payee_account: input.payee_account.trim().to_owned(),
            bec_verified,
        },
    )?;
    let (reserved_after, _) = budget.balances();
    let approved = ev.outcome == EscalationOutcome::ReReviewApproved;
    let next_status = if approved {
        "APPROVED_IN_CALENDAR"
    } else {
        "ESCALATED_CFO"
    };
    if approved {
        let f = form.ok_or_else(|| invalid("Missing payment instruction for approval"))?;
        if saved_form.is_none() {
            db.execute(
                "INSERT INTO trs_payment_instruction(org_id,id,form_jcs) VALUES($1,$2,$3)",
                vec![org.into(), id.into(), encode(&f)?.into()],
            )
            .await?;
        }
        let body =
            encode(&json!({"form":f,"accountId":d.payer_account_id,"payeePartyId":d.payee_id}))?;
        db.create_payment_order(ctx, &body).await?;
        if db
            .execute(
                "UPDATE trs_payment_request SET state='APPROVED_IN_CALENDAR', bec_quarantine_hold=0 WHERE org_id=$1 AND id=$2 AND state='ESCALATED_CFO'",
                vec![org.into(), id.into()],
            )
            .await?
            != 1
        {
            return Err(state_conflict("Payment request state changed concurrently"));
        }
        if db
            .execute(
                "UPDATE trs_bdds_limit SET reserved_minor=$3 WHERE org_id=$1 AND id=$2",
                vec![
                    org.into(),
                    d.limit_id.as_str().into(),
                    reserved_after.minor.into(),
                ],
            )
            .await?
            != 1
        {
            return Err(inaccessible());
        }
        sync_counter_reserve(db, org, d.limit_id.as_str(), reserved_after.minor, now).await?;
    }
    let receipt = json!({
        "aggregateId": input.id,
        "attemptKey": input.attempt_key,
        "intentDigest": digest,
        "status": next_status,
        "previousStatus": "ESCALATED_CFO",
        "outcome": ev.outcome,
        "budgetRevisionNo": active_rev,
        "overAmount": ev.overrun,
        "reservedDelta": ev.reserved_delta,
        "reservedAfter": reserved_after,
        "reason": ev.reason,
        "nextApproverRole": if approved { Value::Null } else { json!("cfo") },
        "order": if approved { json!("draft") } else { Value::Null },
        "payment": "unconfirmed",
        "replayed": false,
    });
    record_audit(db, ctx, principal, ESCALATION_REREVIEW, id, &receipt, now).await?;
    encode(&receipt)
}

async fn cancel_replace(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    principal: &aifina_core::ActorId,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let input: CancelReplaceInput = serde_json::from_str(raw).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    let id = input.id.as_str();
    let digest = jcs_sha256_hex(&json!({
        "op": ESCALATION_CANCEL_REPLACE,
        "id": input.id,
        "newRequestId": input.new_request_id,
        "newAmount": input.new_amount,
        "newPayeeAccount": input.new_payee_account.trim(),
        "becVerified": input.bec_verified,
    }))
    .map_err(invalid)?;
    db.lock_entity(org, id).await?;
    if let Some(replayed) = check_attempt_replay(
        find_attempt(db, org, ESCALATION_CANCEL_REPLACE, &input.attempt_key).await?,
        &digest,
    )? {
        return Ok(replayed);
    }
    let in_flight = query_text_rows(
        db,
        "SELECT id FROM bnk_payment_order_58n WHERE org_id=$1 AND id=$2 AND state<>'DRAFT'",
        vec![org.into(), id.into()],
    )
    .await?;
    if !in_flight.is_empty() {
        return Err(state_conflict("Bank submission already started"));
    }
    let (pending, mut budget, _) = lifecycle::load(db, ctx, &input.id).await?;
    let d = pending.draft().clone();
    let active_rev = load_active_revision(db, org, d.limit_id.as_str())
        .await?
        .unwrap_or(1);
    let mut svc = EscalationService::default();
    let init_key = format!("init:{}", input.attempt_key);
    match pending.state() {
        PaymentRequestState::ApprovedInCalendar => {
            svc.record_signal_approval(
                d.id.clone(),
                d.initiator.clone(),
                principal.clone(),
                &ctx.active_role_id,
                d.amount,
                &d.payee_account,
                active_rev,
                Money::zero(d.amount.currency),
                ctx.policy_epoch,
                init_key,
                &digest,
            )?;
        }
        PaymentRequestState::EscalatedCfo => {
            let (_, overrun) = budget.available_and_overrun(d.amount)?;
            svc.record_initial_stop(
                d.id.clone(),
                d.initiator.clone(),
                d.amount,
                &d.payee_account,
                HoldReason::BudgetLimitExceeded,
                active_rev,
                overrun,
                ctx.policy_epoch,
                init_key,
                &digest,
            )?;
        }
        PaymentRequestState::BecHold => {
            svc.record_initial_stop(
                d.id.clone(),
                d.initiator.clone(),
                d.amount,
                &d.payee_account,
                HoldReason::BecAccountQuarantined,
                active_rev,
                Money::zero(d.amount.currency),
                ctx.policy_epoch,
                init_key,
                &digest,
            )?;
        }
        _ => {
            return Err(state_conflict(
                "Cannot cancel and replace a request that is already closed or settled",
            ));
        }
    }
    let (reserved_before, _) = budget.balances();
    let effective_bec_verified = if pending.state() == PaymentRequestState::BecHold {
        false
    } else {
        input.bec_verified
    };
    let new_entry = svc.cancel_and_replace(
        &mut budget,
        &d.id,
        input.new_request_id.clone(),
        input.new_amount,
        &input.new_payee_account,
        effective_bec_verified,
        principal.clone(),
        &ctx.active_role_id,
        ctx.policy_epoch,
        &input.attempt_key,
        &digest,
    )?;
    let (reserved_after, _) = budget.balances();
    let released = reserved_before
        .checked_sub(reserved_after)
        .map_err(invalid)?;
    if db
        .execute(
            "UPDATE trs_payment_request SET state='CANCELLED', bec_quarantine_hold=0 WHERE org_id=$1 AND id=$2 AND state IN ('APPROVED_IN_CALENDAR','ESCALATED_CFO','BEC_HOLD')",
            vec![org.into(), id.into()],
        )
        .await?
        != 1
    {
        return Err(state_conflict("Source payment request changed concurrently"));
    }
    if released.minor > 0 {
        if db
            .execute(
                "UPDATE trs_bdds_limit SET reserved_minor=$3 WHERE org_id=$1 AND id=$2",
                vec![
                    org.into(),
                    d.limit_id.as_str().into(),
                    reserved_after.minor.into(),
                ],
            )
            .await?
            != 1
        {
            return Err(inaccessible());
        }
        sync_counter_reserve(db, org, d.limit_id.as_str(), reserved_after.minor, now).await?;
    }
    let is_held = new_entry.outcome == EscalationOutcome::HeldBec;
    let new_state = if is_held { "BEC_HOLD" } else { "DRAFT" };
    let new_payee_id = input.new_payee_id.as_ref().unwrap_or(&d.payee_id);
    let insert_sql = "INSERT INTO trs_payment_request (org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,earmarked_contract,planned_day,statutory_priority_21,priority_bucket,amount_minor,paid_minor,state,bec_quarantine_hold)
        SELECT $1,$2,$3,b.id,p.id,$6,$7,$8,nullif($9,''),$10,$11,$12,$13,0,$14,$15
        FROM bnk_account b JOIN party_party p ON p.org_id=b.org_id WHERE b.org_id=$1 AND b.id=$4 AND p.id=$5 AND b.currency_code=$8 AND p.is_active";
    let args = vec![
        org.into(),
        input.new_request_id.as_str().into(),
        d.limit_id.as_str().into(),
        d.payer_account_id.as_str().into(),
        new_payee_id.as_str().into(),
        principal.as_str().into(),
        new_entry.payee_account.as_str().into(),
        new_entry.amount.currency.as_str().into(),
        d.earmarked_contract
            .as_ref()
            .map_or("", PrefixedUlid::as_str)
            .into(),
        d.planned_day.to_string().into(),
        i64::from(d.statutory_priority_21).into(),
        i64::from(d.priority_bucket).into(),
        new_entry.amount.minor.into(),
        new_state.into(),
        i64::from(is_held).into(),
    ];
    if db.execute(insert_sql, args).await? != 1 {
        return Err(inaccessible());
    }
    let receipt = json!({
        "aggregateId": input.id,
        "attemptKey": input.attempt_key,
        "intentDigest": digest,
        "status": "CANCELLED",
        "newRequestId": input.new_request_id,
        "newStatus": new_state,
        "newOutcome": new_entry.outcome,
        "linkedPreviousRequestId": new_entry.linked_previous_request_id,
        "releasedAmount": released,
        "reservedAfter": reserved_after,
        "order": Value::Null,
        "payment": "unconfirmed",
        "replayed": false,
    });
    record_audit(
        db,
        ctx,
        principal,
        ESCALATION_CANCEL_REPLACE,
        id,
        &receipt,
        now,
    )
    .await?;
    encode(&receipt)
}
