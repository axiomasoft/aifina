//! Persistent review-mode bank sync intent binding and post-drop recovery.
use crate::engines::bank::storage::{encode, encode_value, invalid, optional_row};
use aifina_core::{DateRange, OrgId, PaymentId, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_tax::ports::TaxStorePort;
use aifina_treasury::statement_import::{
    ClientChannel, INTERACTIVE_IMPORT_VERSION, ImportContractPolicy,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Marker distinguishing review-only pull intents from legacy auto-apply polls.
pub(crate) const REVIEW_ONLY_MODE: &str = "REVIEW_ONLY";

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

/// Check whether a persisted `request_jcs` represents a review-mode pull intent.
#[must_use]
pub(crate) fn is_review_intent(raw: &str) -> bool {
    raw.starts_with('{') && serde_json::from_str::<ReviewSyncIntent>(raw).is_ok()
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
        "connectionId": conn,
        "account20": req.account20,
        "period": period,
    });
    let request_sha256 = jcs_sha256_hex(&bound).map_err(invalid)?;
    let intent = ReviewSyncIntent {
        contract_version: req.contract_version,
        mode: REVIEW_ONLY_MODE.to_owned(),
        org_id: ctx.org_id.clone(),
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
        if stored_jcs != &canonical {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "intentKey reused with different bank sync parameters",
            )
            .with_status(409));
        }
        let job_id = existing.get("id").ok_or_else(|| invalid("job"))?;
        let state = existing.get("state").ok_or_else(|| invalid("state"))?;
        return encode_value(&json!({
            "aggregateId": job_id,
            "connectionId": existing.get("connection_id"),
            "status": state,
            "mode": REVIEW_ONLY_MODE,
            "contractVersion": intent.contract_version,
            "replayed": true,
        }));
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

/// Read back a previously queued or completed sync job by its scoped intent key.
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
        "SELECT id,connection_id,job_kind,state,request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2",
        vec![ctx.org_id.as_str().into(), req.intent_key.as_str().into()],
    )
    .await?
    else {
        return Ok("null".into());
    };
    let request_jcs = row.get("request_jcs").map(String::as_str).unwrap_or("");
    let review_mode = is_review_intent(request_jcs);
    encode_value(&json!({
        "aggregateId": row.get("id"),
        "connectionId": row.get("connection_id"),
        "jobKind": row.get("job_kind"),
        "status": row.get("state"),
        "intentKey": req.intent_key,
        "mode": if review_mode { REVIEW_ONLY_MODE } else { "LEGACY_SYNC" },
    }))
}

#[cfg(test)]
#[path = "intent_tests.rs"]
mod tests;
