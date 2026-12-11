//! Detached archival signature restamp outbox scheduler and drainer.

use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::{
    CadesLevel, CmsSignature, CustodyBlobRef, DualDbSqlTx, FileCustodyPort, SignatureRestampPort,
    SignatureRestampRequest, SqlParam,
};
use serde::{Deserialize, Serialize};

use crate::invalid;

/// Canonical outbox topic for detached archive signature restamping.
pub const RESTAMP_OUTBOX_TOPIC: &str = "docs.archive.restamp";

/// Default lead window before TSA expiry (90 days in milliseconds).
pub const RESTAMP_WINDOW_MS: i64 = 90 * 86_400_000;

/// Payload stored in `sys_outbox` for [`RESTAMP_OUTBOX_TOPIC`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestampJobPayload {
    /// Target document prefixed ULID.
    pub document_id: PrefixedUlid,
    /// Archive artifact identifier.
    pub artifact_id: String,
    /// Signature identifier.
    pub signature_id: String,
    /// Content-addressed original payload reference.
    pub blob_ref: CustodyBlobRef,
    /// Optional RFC 3161 TSA server URL override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tsa_url: Option<String>,
}

/// Outcome of draining one due restamp job from `sys_outbox`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestampDrainOutcome {
    /// Number of outbox jobs processed (`0` or `1`).
    pub processed: usize,
    /// Processed signature identifier, if any.
    pub signature_id: Option<String>,
    /// Newly recorded evidence sequence number, if any.
    pub evidence_seq: Option<i64>,
}

/// Enqueues a detached restamp job into `sys_outbox` at `due_at_ms`.
pub async fn schedule_restamp_job<T: DualDbSqlTx>(
    db: &mut T,
    ctx: &TenantCtx,
    payload: &RestampJobPayload,
    due_at_ms: i64,
    now_ms: i64,
) -> Result<String, ProblemDetails> {
    let event_id = PrefixedUlid::generate("evt").map_err(invalid)?.to_string();
    let payload_jcs = canonicalize_jcs_string(payload).map_err(invalid)?;
    db.execute(
        "UPDATE doc_ukep_signature SET next_restamp_at_ms=$3 WHERE org_id=$1 AND id=$2",
        vec![
            ctx.org_id.as_str().into(),
            payload.signature_id.as_str().into(),
            due_at_ms.into(),
        ],
    )
    .await?;
    db.execute(
        "INSERT INTO sys_outbox (event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7)",
        vec![
            event_id.as_str().into(),
            ctx.org_id.as_str().into(),
            RESTAMP_OUTBOX_TOPIC.into(),
            SqlParam::Json(payload_jcs),
            "PENDING".into(),
            due_at_ms.into(),
            now_ms.into(),
        ],
    )
    .await?;
    Ok(event_id)
}

/// Drains at most one due [`RESTAMP_OUTBOX_TOPIC`] job using [`FileCustodyPort`]
/// and [`SignatureRestampPort`], persisting new `doc_archive_evidence`.
pub async fn drain_restamp_outbox<T: DualDbSqlTx>(
    db: &mut T,
    custody: &dyn FileCustodyPort,
    restamper: &dyn SignatureRestampPort,
    ctx: &TenantCtx,
    now_ms: i64,
    skip_locked: bool,
) -> Result<RestampDrainOutcome, ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "archive sweep requires organization-wide visibility",
        )
        .with_status(403));
    }
    db.verify_org(ctx).await?;
    let org = ctx.org_id.as_str();
    let lock_clause = if skip_locked {
        " FOR UPDATE SKIP LOCKED"
    } else {
        ""
    };
    let outbox_sql = format!(
        "SELECT event_id,payload_jcs FROM sys_outbox WHERE org_id=$1 AND topic=$2 AND status='PENDING' AND occurred_at_ms<=$3 ORDER BY occurred_at_ms,event_id LIMIT 1{lock_clause}"
    );
    let jobs = db
        .query_rows(
            &outbox_sql,
            vec![org.into(), RESTAMP_OUTBOX_TOPIC.into(), now_ms.into()],
        )
        .await?;
    let Some(job) = jobs.first() else {
        return Ok(RestampDrainOutcome {
            processed: 0,
            signature_id: None,
            evidence_seq: None,
        });
    };

    let event_id = job.s("event_id")?;
    let payload: RestampJobPayload =
        serde_json::from_str(job.text("payload_jcs")?).map_err(invalid)?;

    let sig_rows = db
        .query_rows(
            "SELECT COALESCE(v.cms_der,s.cms_der) AS cms_der, COALESCE(v.evidence_seq,0) AS evidence_seq FROM doc_ukep_signature s LEFT JOIN doc_archive_evidence v ON v.org_id=s.org_id AND v.cades_signature_id=s.id AND v.artifact_id=$3 WHERE s.org_id=$1 AND s.id=$2 ORDER BY v.evidence_seq DESC LIMIT 1",
            vec![
                org.into(),
                payload.signature_id.as_str().into(),
                payload.artifact_id.as_str().into(),
            ],
        )
        .await?;
    let sig_row = sig_rows.first().ok_or_else(|| {
        ProblemDetails::from_code("aifina.resource.not_found", "archive signature unavailable")
            .with_status(404)
    })?;

    let prior_cms = sig_row.blob("cms_der")?;
    let prev_seq = sig_row.i("evidence_seq")?;
    let next_seq = prev_seq
        .checked_add(1)
        .ok_or_else(|| invalid("evidence sequence overflow"))?;

    let original_bytes = custody
        .get_blob_stream(&ctx.org_id, &payload.blob_ref, None, None)
        .await?;

    let restamp_req = SignatureRestampRequest {
        document_id: payload.document_id.clone(),
        original_payload_bytes: original_bytes,
        prior_signature: CmsSignature {
            detached: true,
            level: CadesLevel::CadesXLongType1,
            der_bytes: prior_cms,
        },
        tsa_url: payload.tsa_url.clone(),
    };
    let next_sig = restamper.restamp_signature(&restamp_req).await?;
    if !next_sig.detached || next_sig.level != CadesLevel::CadesEA || next_sig.der_bytes.is_empty()
    {
        return Err(invalid("restamp port did not return detached CAdES-E-A"));
    }

    let evidence_id = PrefixedUlid::generate("evd").map_err(invalid)?.to_string();
    db.execute(
        "INSERT INTO doc_archive_evidence (org_id,id,artifact_id,cades_signature_id,evidence_seq,cms_der,restamped_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7)",
        vec![
            org.into(),
            evidence_id.as_str().into(),
            payload.artifact_id.as_str().into(),
            payload.signature_id.as_str().into(),
            next_seq.into(),
            SqlParam::Bytes(next_sig.der_bytes),
            now_ms.into(),
        ],
    )
    .await?;
    db.execute(
        "UPDATE sys_outbox SET status='SENT' WHERE org_id=$1 AND event_id=$2 AND status='PENDING'",
        vec![org.into(), event_id.as_str().into()],
    )
    .await?;

    Ok(RestampDrainOutcome {
        processed: 1,
        signature_id: Some(payload.signature_id),
        evidence_seq: Some(next_seq),
    })
}
