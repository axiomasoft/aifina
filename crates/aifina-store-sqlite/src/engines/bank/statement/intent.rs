//! Persistent review-mode bank sync intent binding and post-drop recovery.
use crate::engines::bank::storage::{encode, encode_value, invalid, optional_row};
use aifina_core::{
    ActorId, DateRange, OrgId, PaymentId, ProblemDetails, TenantCtx, jcs_sha256_hex,
};
use aifina_tax::ports::TaxStorePort;
use aifina_treasury::statement_import::{
    ClientChannel, INTERACTIVE_IMPORT_VERSION, ImportContractPolicy,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Marker distinguishing review-only pull intents from legacy auto-apply polls.
pub(crate) const REVIEW_ONLY_MODE: &str = "REVIEW_ONLY";
/// Default bank booking timezone tag attached to interactive attempts.
pub(crate) const DEFAULT_BANK_TIMEZONE: &str = "Europe/Moscow";
/// Initial batch schema version recorded when a worker reply is held for review.
pub(crate) const INITIAL_BATCH_VERSION: u64 = 1;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReviewSyncRequest {
    connection_id: PaymentId,
    account20: String,
    period: DateRange,
    #[serde(default = "default_version")]
    contract_version: String,
}

fn default_version() -> String {
    INTERACTIVE_IMPORT_VERSION.to_owned()
}

/// Canonical payload persisted in `bnk_sync_job.request_jcs` for review-mode pulls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ReviewSyncIntent {
    pub(crate) contract_version: String,
    pub(crate) mode: String,
    pub(crate) org_id: OrgId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) actor_id: Option<ActorId>,
    pub(crate) connection_id: PaymentId,
    pub(crate) account20: String,
    pub(crate) period: DateRange,
    pub(crate) request_sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IntentLookup {
    intent_key: String,
}

/// Marker persisted once a review-only worker reply is held for comparison.
pub(crate) const PARSED_AWAITING_REVIEW: &str = "PARSED_AWAITING_REVIEW";

/// Canonical staged worker reply stored in `bnk_sync_job.request_jcs` after receipt.
/// Retains both the original immutable [`ReviewSyncIntent`] and full [`RawBankStatementBatch`]
/// so post-`DONE` replays never falsely conflict and comparisons survive restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StagedReviewReply {
    pub(crate) contract_version: String,
    pub(crate) mode: String,
    pub(crate) stage_status: String,
    pub(crate) batch_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) batch_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) original_intent: Option<ReviewSyncIntent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) raw_batch: Option<aifina_ports::RawBankStatementBatch>,
    pub(crate) attempt: aifina_treasury::statement_import::ImportAttemptView,
}

/// Check whether a persisted `request_jcs` represents a review-mode pull intent.
#[must_use]
pub(crate) fn is_review_intent(raw: &str) -> bool {
    raw.starts_with('{') && serde_json::from_str::<ReviewSyncIntent>(raw).is_ok()
}

/// Decode a persisted review-mode pull intent strictly.
pub(crate) fn parse_review_intent(raw: &str) -> Result<ReviewSyncIntent, ProblemDetails> {
    serde_json::from_str(raw).map_err(invalid)
}

/// Check whether a persisted `request_jcs` holds a staged review reply awaiting comparison.
#[must_use]
pub(crate) fn parse_staged_reply(raw: &str) -> Option<StagedReviewReply> {
    raw.starts_with('{')
        .then(|| serde_json::from_str::<StagedReviewReply>(raw).ok())
        .flatten()
}

/// Build a zero-write `StagedReviewReply` JSON from a validated worker batch,
/// keeping the original immutable intent and full raw batch for post-`DONE`
/// replay and restart-safe comparison.
pub(crate) async fn stage_worker_reply(
    db: &mut impl super::StatementStore,
    ctx: &TenantCtx,
    connection: &PaymentId,
    job_id: &PaymentId,
    intent_key: &str,
    intent: &ReviewSyncIntent,
    batch: &aifina_ports::RawBankStatementBatch,
) -> Result<String, ProblemDetails> {
    if batch.account20 != intent.account20 || batch.period != intent.period {
        return Err(invalid("unexpected statement scope"));
    }
    let catalog = super::accounts(db, ctx, connection).await?;
    let account = catalog
        .get(&batch.account20)
        .ok_or_else(|| invalid("provider returned a foreign account"))?;
    for e in &batch.entries {
        if e.booking_date < batch.period.start()
            || e.booking_date > batch.period.end()
            || e.amount.currency != account.currency
            || e.amount.minor < 0
        {
            return Err(invalid("inconsistent statement"));
        }
    }
    let prior = super::rows::load(
        db,
        ctx,
        "AND account_id=$2",
        vec![ctx.org_id.as_str().into(), account.id.as_str().into()],
    )
    .await?;
    let scope = aifina_treasury::dedup::StatementScope {
        org: ctx.org_id.clone(),
        account: account.id.clone(),
    };
    let account_id: PaymentId = account.id.as_str().parse().map_err(invalid)?;
    let classified = super::stage::classify_account(
        &scope,
        account_id,
        &batch.account20,
        account.currency,
        &batch.entries,
        None,
        &batch.period,
        &prior,
    )?;
    let batch_sha256 = jcs_sha256_hex(batch).map_err(invalid)?;
    let attempt = aifina_treasury::statement_import::ImportAttemptView {
        contract_version: intent.contract_version.clone(),
        attempt_id: job_id.clone(),
        intent_key: intent_key.to_owned(),
        preview_version: 1,
        state: aifina_treasury::statement_import::AttemptState::Parsed,
        source_kind: aifina_treasury::statement_import::AttemptSourceKind::ApiPoll,
        period: batch.period,
        connection_id: Some(connection.clone()),
        bank_timezone: Some(DEFAULT_BANK_TIMEZONE.to_owned()),
        source_sha256: Some(batch_sha256.clone()),
        source_version: INITIAL_BATCH_VERSION,
        supersedes_attempt_id: None,
        accounts: vec![classified],
        legacy_fallback_used: false,
    };
    let staged = StagedReviewReply {
        contract_version: intent.contract_version.clone(),
        mode: REVIEW_ONLY_MODE.to_owned(),
        stage_status: PARSED_AWAITING_REVIEW.to_owned(),
        batch_sha256,
        batch_version: Some(INITIAL_BATCH_VERSION),
        original_intent: Some(intent.clone()),
        raw_batch: Some(batch.clone()),
        attempt,
    };
    encode(&staged)
}

fn access_denied(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.authz.access_denied", detail.to_owned()).with_status(403)
}

fn verify_intent_actor(intent: &ReviewSyncIntent, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    if intent.org_id != ctx.org_id {
        return Err(access_denied("intent belongs to another organization"));
    }
    if let Some(owner) = &intent.actor_id
        && owner != &ctx.actor_id
    {
        return Err(access_denied("intent belongs to another actor"));
    }
    Ok(())
}

/// Persist or replay a review-mode sync intent under the organization/connection lock.
pub(crate) async fn enqueue_review_sync(
    db: &mut impl super::StatementStore,
    ctx: &TenantCtx,
    raw: &str,
    idem: &str,
    policy: &ImportContractPolicy,
) -> Result<String, ProblemDetails> {
    if idem.trim().is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "intentKey is required",
        )
        .with_status(400));
    }
    let req: ReviewSyncRequest = serde_json::from_str(raw).map_err(invalid)?;
    policy.negotiate(ClientChannel::WebOpenApi, &req.contract_version, true)?;
    let period = DateRange::new(req.period.start(), req.period.end()).map_err(invalid)?;
    if req.account20.len() != 20 || !req.account20.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid("account20"));
    }
    let org = ctx.org_id.as_str();
    let conn = req.connection_id.as_str();
    let bound = json!({
        "contractVersion": req.contract_version,
        "mode": REVIEW_ONLY_MODE,
        "orgId": org,
        "actorId": ctx.actor_id,
        "connectionId": conn,
        "account20": req.account20,
        "period": period,
    });
    let request_sha256 = jcs_sha256_hex(&bound).map_err(invalid)?;
    let intent = ReviewSyncIntent {
        contract_version: req.contract_version,
        mode: REVIEW_ONLY_MODE.to_owned(),
        org_id: ctx.org_id.clone(),
        actor_id: Some(ctx.actor_id.clone()),
        connection_id: req.connection_id.clone(),
        account20: req.account20,
        period,
        request_sha256,
    };
    let canonical = encode(&intent)?;

    // Serialize competing requests sharing the same connection and idempotency key.
    db.lock_entity(org, conn).await?;
    let auth = optional_row(
        db,
        "SELECT connection_id FROM bnk_account WHERE org_id=$1 AND connection_id=$2 AND account_20=$3",
        vec![org.into(), conn.into(), intent.account20.as_str().into()],
    )
    .await?;
    if auth.is_none() {
        return Err(invalid("account"));
    }
    if let Some(existing) = optional_row(
        db,
        "SELECT id,connection_id,state,request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2",
        vec![org.into(), idem.into()],
    )
    .await?
    {
        let stored_jcs = existing
            .get("request_jcs")
            .ok_or_else(|| invalid("request_jcs"))?;
        let (stored_intent, staged_reply) = if let Some(staged) = parse_staged_reply(stored_jcs) {
            let orig = staged.original_intent.clone().ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.idempotency.payload_mismatch",
                    "stored staged reply is missing original intent binding",
                )
                .with_status(409)
            })?;
            (orig, Some(staged))
        } else if is_review_intent(stored_jcs) {
            (parse_review_intent(stored_jcs)?, None)
        } else {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "intentKey already bound to a different import mode",
            )
            .with_status(409));
        };
        verify_intent_actor(&stored_intent, ctx)?;
        if stored_intent != intent {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "intentKey reused with different bank sync parameters",
            )
            .with_status(409));
        }
        let job_id = existing.get("id").ok_or_else(|| invalid("job"))?;
        let state = existing.get("state").ok_or_else(|| invalid("state"))?;
        let mut response = json!({
            "aggregateId": job_id,
            "connectionId": existing.get("connection_id"),
            "status": state,
            "mode": REVIEW_ONLY_MODE,
            "contractVersion": intent.contract_version,
            "replayed": true,
        });
        if let Some(staged) = staged_reply
            && let Some(obj) = response.as_object_mut()
        {
            obj.insert("stageStatus".into(), json!(staged.stage_status));
            obj.insert("batchSha256".into(), json!(staged.batch_sha256));
            obj.insert(
                "batchVersion".into(),
                json!(staged.batch_version.unwrap_or(INITIAL_BATCH_VERSION)),
            );
            obj.insert("attempt".into(), json!(staged.attempt));
        }
        return encode_value(&response);
    }
    let id = PaymentId::generate();
    db.execute(
        "INSERT INTO bnk_sync_job (org_id,id,connection_id,request_key,job_kind,request_jcs,state)
         VALUES ($1,$2,$3,$4,'STATEMENT',$5,'QUEUED')",
        vec![
            org.into(),
            id.as_str().into(),
            conn.into(),
            idem.into(),
            canonical.into(),
        ],
    )
    .await?;
    encode_value(&json!({
        "aggregateId": id,
        "connectionId": req.connection_id,
        "status": "QUEUED",
        "mode": REVIEW_ONLY_MODE,
        "contractVersion": intent.contract_version,
        "replayed": false,
    }))
}

/// Read back a previously queued or completed review-mode sync job by its scoped intent key.
/// Never discloses legacy sync jobs, cross-actor jobs, or revoked connections.
/// Remains available even when new review-mode writes are disabled during rollback.
pub(crate) async fn lookup_by_intent(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let req: IntentLookup = serde_json::from_str(raw).map_err(invalid)?;
    if req.intent_key.trim().is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "intentKey is required",
        )
        .with_status(400));
    }
    let Some(row) = optional_row(
        db,
        "SELECT id,connection_id,job_kind,state,request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2 AND job_kind='STATEMENT'",
        vec![ctx.org_id.as_str().into(), req.intent_key.as_str().into()],
    )
    .await?
    else {
        return Ok("null".into());
    };
    let request_jcs = row.get("request_jcs").map(String::as_str).unwrap_or("");
    let conn_id = row
        .get("connection_id")
        .ok_or_else(|| invalid("connection_id"))?;
    if let Some(staged) = parse_staged_reply(request_jcs) {
        if let Some(orig) = &staged.original_intent {
            verify_intent_actor(orig, ctx)?;
            let authorized = optional_row(
                db,
                "SELECT connection_id FROM bnk_account WHERE org_id=$1 AND connection_id=$2 AND account_20=$3",
                vec![
                    ctx.org_id.as_str().into(),
                    conn_id.as_str().into(),
                    orig.account20.as_str().into(),
                ],
            )
            .await?;
            if authorized.is_none() {
                return Err(access_denied("account or connection access revoked"));
            }
        }
        return encode_value(&json!({
            "aggregateId": row.get("id"),
            "connectionId": conn_id,
            "jobKind": row.get("job_kind"),
            "status": row.get("state"),
            "intentKey": req.intent_key,
            "mode": REVIEW_ONLY_MODE,
            "stageStatus": staged.stage_status,
            "batchSha256": staged.batch_sha256,
            "batchVersion": staged.batch_version.unwrap_or(INITIAL_BATCH_VERSION),
            "rawBatch": staged.raw_batch,
            "attempt": staged.attempt,
        }));
    }
    if !is_review_intent(request_jcs) {
        // Never leak LEGACY_SYNC, receipts, disputes, or other modes through interactive lookup.
        return Ok("null".into());
    }
    let intent = parse_review_intent(request_jcs)?;
    verify_intent_actor(&intent, ctx)?;
    let authorized = optional_row(
        db,
        "SELECT connection_id FROM bnk_account WHERE org_id=$1 AND connection_id=$2 AND account_20=$3",
        vec![
            ctx.org_id.as_str().into(),
            conn_id.as_str().into(),
            intent.account20.as_str().into(),
        ],
    )
    .await?;
    if authorized.is_none() {
        return Err(access_denied("account or connection access revoked"));
    }
    encode_value(&json!({
        "aggregateId": row.get("id"),
        "connectionId": conn_id,
        "jobKind": row.get("job_kind"),
        "status": row.get("state"),
        "intentKey": req.intent_key,
        "mode": REVIEW_ONLY_MODE,
        "contractVersion": intent.contract_version,
    }))
}

#[cfg(test)]
#[path = "hold_tests.rs"]
mod hold_tests;
#[cfg(test)]
#[path = "intent_tests.rs"]
mod tests;
