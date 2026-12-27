//! Transactional SQL adapter wiring [`PaymentReplacementCoordinator`] into `treasury_requests`.
use super::super::helpers::{encode, field, inaccessible, invalid, optional_row, query_text_rows};
use super::{Audit, TreasurySqlHost, identity, lifecycle, persist_audit};
use crate::{
    execution_limit_guard::HandoffOutcome,
    payment_replacement::{PaymentReplacementCoordinator, ReplacementProposal},
    payment_request::PaymentRequestState,
};
use aifina_authz::SodAuditRecord;
use aifina_core::{ActorKind, Money, PartyId, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::DualDbSqlTx;
use serde::Deserialize;
use serde_json::{Value, json};

/// Command key for closing the prior payment request basis and creating a linked replacement.
pub const REPLACE: &str = "treasury.payment_request.replace";

tokio::task_local! {
    /// Optional rollback flag overriding `AIFINA_TREASURY_REPLACE_DISABLED`.
    pub static REPLACEMENT_ENABLED: bool;
}

fn replacement_enabled() -> bool {
    REPLACEMENT_ENABLED
        .try_with(|v| *v)
        .unwrap_or_else(|_| std::env::var("AIFINA_TREASURY_REPLACE_DISABLED").as_deref() != Ok("1"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReplaceInput {
    attempt_key: String,
    source_request_id: PaymentId,
    new_request_id: PaymentId,
    expected_revision: i64,
    #[serde(default)]
    prior_approval_id: String,
    new_amount: Money,
    new_payee_id: PartyId,
    new_payee_account: String,
    #[serde(default)]
    payee_verified: bool,
    #[serde(default)]
    bec_quarantine_hold: bool,
    #[serde(default)]
    policy_epoch: Option<u64>,
    reason: String,
}

/// Read the committed replacement lineage for a source request ID (remains available during rollback).
pub async fn lineage_for_source(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    source_request_id: &PaymentId,
) -> Result<Option<Value>, ProblemDetails> {
    let rows = query_text_rows(
        db,
        "SELECT reason FROM sys_audit_record WHERE org_id=$1 AND action=$2 AND object_id=$3 ORDER BY created_at DESC LIMIT 1",
        vec![
            ctx.org_id.as_str().into(),
            REPLACE.into(),
            source_request_id.as_str().into(),
        ],
    )
    .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let raw = field(row, "reason")?;
    Ok(Some(serde_json::from_str(raw).map_err(invalid)?))
}

async fn find_attempt(
    db: &mut impl DualDbSqlTx,
    org: &str,
    attempt_key: &str,
) -> Result<Option<Value>, ProblemDetails> {
    let needle = encode(&attempt_key)?;
    let rows = query_text_rows(
        db,
        "SELECT reason FROM sys_audit_record WHERE org_id=$1 AND action=$2 AND replace(reason,$3,'')<>reason",
        vec![org.into(), REPLACE.into(), needle.into()],
    )
    .await?;
    for row in rows {
        if let Ok(parsed) = serde_json::from_str::<Value>(field(&row, "reason")?)
            && parsed["attemptKey"].as_str() == Some(attempt_key)
        {
            return Ok(Some(parsed));
        }
    }
    Ok(None)
}

async fn release_dual_counter_on_cancel(
    db: &mut impl TreasurySqlHost,
    org: &str,
    limit_id: &str,
    currency: aifina_core::CurrencyCode,
    delta_minor: i64,
    now: i64,
) -> Result<(), ProblemDetails> {
    if delta_minor <= 0 {
        return Ok(());
    }
    if !db.has_budget_counter_table().await? {
        return Ok(());
    }
    let Some(row) = optional_row(
        db,
        "SELECT currency_code, split_status, CAST(request_reserved_minor AS TEXT) AS request_reserved_minor
         FROM trs_budget_counter WHERE org_id=$1 AND id=$2",
        vec![org.into(), limit_id.into()],
    )
    .await?
    .map(|r| r.to_text_map()) else {
        return Ok(());
    };
    if row.get("split_status").map(String::as_str) == Some("UNSPLIT_LEGACY_HOLD") {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.budget_unsplit_legacy_hold",
            "Budget line has unsplit legacy reserve and cannot release split counters",
        )
        .with_status(409));
    }
    if row.get("currency_code").map(String::as_str) != Some(currency.as_str()) {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.budget_currency_mismatch",
            "Budget counter currency does not match payment request currency",
        )
        .with_status(422));
    }
    let req_res: i64 = super::super::helpers::parsed(&row, "request_reserved_minor")?;
    let next_req = req_res.checked_sub(delta_minor).ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.treasury.budget_reserve_insufficient",
            "Replacement release exceeds request reserved balance",
        )
        .with_status(409)
    })?;
    if db
        .execute(
            "UPDATE trs_budget_counter SET request_reserved_minor=$3, updated_at_ms=$4 WHERE org_id=$1 AND id=$2",
            vec![org.into(), limit_id.into(), next_req.into(), now.into()],
        )
        .await?
        != 1
    {
        return Err(inaccessible());
    }
    Ok(())
}

/// Atomically cancel the prior request, release its reserve once, record lineage, and create a
/// linked replacement draft (`DRAFT` or `BEC_HOLD`) under entity and budget locks.
pub(super) async fn replace(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    if ctx.actor_kind != ActorKind::Human {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Only a human actor may replace a payment request",
        )
        .with_status(403));
    }
    let input: ReplaceInput = serde_json::from_str(raw).map_err(invalid)?;
    let principal = identity(ctx)?;
    let proposal = ReplacementProposal {
        attempt_key: input.attempt_key.clone(),
        source_request_id: input.source_request_id.clone(),
        new_request_id: input.new_request_id.clone(),
        expected_revision: input.expected_revision,
        prior_approval_id: input.prior_approval_id.clone(),
        new_amount: input.new_amount,
        new_payee_id: input.new_payee_id.clone(),
        new_payee_account: input.new_payee_account.clone(),
        payee_verified: input.payee_verified,
        bec_quarantine_hold: input.bec_quarantine_hold,
        actor_id: principal.clone(),
        policy_epoch: input.policy_epoch.unwrap_or(ctx.policy_epoch),
        reason: input.reason.clone(),
    };
    let digest = proposal.intent_digest()?;
    let org = ctx.org_id.as_str();
    let source_id = input.source_request_id.as_str();

    db.lock_entity(org, source_id).await?;
    // Replay / payload mismatch check runs BEFORE the rollback gate so prior outcomes stay readable.
    if let Some(existing) = find_attempt(db, org, &input.attempt_key).await? {
        if existing["intentDigest"].as_str() != Some(digest.as_str()) {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "Idempotency key was already committed with a different replacement payload",
            )
            .with_status(409));
        }
        return encode(&json!({
            "aggregateId": input.source_request_id,
            "newRequestId": existing["newRequestId"],
            "status": existing["status"],
            "newState": existing["newState"],
            "releasedAmount": existing["releasedAmount"],
            "replayed": true,
            "lineage": existing,
        }));
    }

    if !replacement_enabled() {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.replacement_disabled",
            "Payment replacement is disabled; existing lineage remains readable",
        )
        .with_status(503));
    }

    if lineage_for_source(db, ctx, &input.source_request_id)
        .await?
        .is_some()
    {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.already_replaced",
            "Source request already has a linked replacement",
        )
        .with_status(409));
    }

    let (mut source, mut budget, _) = lifecycle::load(db, ctx, &input.source_request_id).await?;
    let in_flight = query_text_rows(
        db,
        "SELECT state FROM bnk_payment_order_58n WHERE org_id=$1 AND id=$2 AND state<>'DRAFT'",
        vec![org.into(), source_id.into()],
    )
    .await?;
    let handoff = in_flight.first().map(|_| HandoffOutcome::UnknownOutcome);

    let mut coord = PaymentReplacementCoordinator::new(true);
    let receipt = coord.replace(&mut source, &mut budget, handoff, proposal)?;
    let Some(replacement) = receipt.replacement else {
        return Err(invalid("Expected newly created replacement draft"));
    };
    let (reserved_after, consumed_after) = budget.balances();
    let released_minor = receipt.lineage.released_amount.minor;

    if released_minor > 0
        && db
            .execute(
                "UPDATE trs_bdds_limit SET reserved_minor=$3, consumed_minor=$4 WHERE org_id=$1 AND id=$2",
                vec![
                    org.into(),
                    source.draft().limit_id.as_str().into(),
                    reserved_after.minor.into(),
                    consumed_after.minor.into(),
                ],
            )
            .await?
            != 1
    {
        return Err(inaccessible());
    }
    release_dual_counter_on_cancel(
        db,
        org,
        source.draft().limit_id.as_str(),
        source.draft().amount.currency,
        released_minor,
        now,
    )
    .await?;

    if db
        .execute(
            "UPDATE trs_payment_request SET state='CANCELLED', paid_minor=$3, settled_rows_jcs=$4, bec_quarantine_hold=0 WHERE org_id=$1 AND id=$2 AND state<>'CANCELLED'",
            vec![
                org.into(),
                source_id.into(),
                source.paid().minor.into(),
                encode(source.settled_rows())?.into(),
            ],
        )
        .await?
        != 1
    {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.payment_state_conflict",
            "Source payment request changed concurrently",
        )
        .with_status(409));
    }

    let d = replacement.draft();
    let is_held = replacement.state() == PaymentRequestState::BecHold;
    let new_state = if is_held { "BEC_HOLD" } else { "DRAFT" };
    let insert_sql = "INSERT INTO trs_payment_request (org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,earmarked_contract,planned_day,statutory_priority_21,priority_bucket,amount_minor,paid_minor,state,bec_quarantine_hold)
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
        new_state.into(),
        i64::from(is_held).into(),
    ];
    if db.execute(insert_sql, args).await? != 1 {
        return Err(inaccessible());
    }

    let lineage_json = serde_json::to_value(&receipt.lineage).map_err(invalid)?;
    let mut audit = Audit::default();
    audit.0.push(SodAuditRecord {
        org_id: ctx.org_id.clone(),
        principal_id: principal.to_string(),
        action: REPLACE.to_owned(),
        severity: "info".to_owned(),
        rule_code: "PAYMENT_REPLACE".to_owned(),
        object_id: source_id.to_owned(),
        reason: encode(&lineage_json)?,
    });
    persist_audit(db, ctx, audit, now).await?;

    encode(&json!({
        "aggregateId": input.source_request_id,
        "newRequestId": d.id,
        "status": lineage_json["status"],
        "newState": new_state,
        "releasedAmount": receipt.lineage.released_amount,
        "reservedAfter": reserved_after,
        "replayed": false,
        "lineage": lineage_json,
    }))
}
