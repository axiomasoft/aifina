//! WORM document sealing over [`DualDbSqlTx`] and [`FileCustodyPort`].

use aifina_core::{
    BusinessDate, DocumentId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_value,
};
use aifina_ports::{CustodyBlobRef, DualDbSqlTx, FileCustodyPort, SqlParam};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::invalid;
use crate::retention::{
    CustodyMutation, RetentionHorizonCalculator, RetentionRule, guard_mutation, manifest_blake3,
};

/// Single artifact payload to be sealed into immutable WORM custody.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SealArtifactInput {
    /// Logical filename within the archive manifest.
    pub filename: String,
    /// Raw artifact bytes.
    pub bytes: Vec<u8>,
    /// MIME content type.
    pub content_type: String,
}

/// Request to seal a document and its artifacts under a retention rule.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WormSealRequest {
    /// Target document identifier.
    pub document_id: DocumentId,
    /// Retention rule governing the sealed manifest.
    pub retention_rule: RetentionRule,
    /// Reporting period end date.
    pub period_end: BusinessDate,
    /// Optional event date for event-triggered retention rules.
    pub event_date: Option<BusinessDate>,
    /// Artifacts to seal atomically.
    pub artifacts: Vec<SealArtifactInput>,
}

/// Persisted artifact metadata produced by [`seal_worm_document`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SealedArtifactRecord {
    /// Generated artifact identifier.
    pub artifact_id: String,
    /// Logical filename.
    pub filename: String,
    /// Content-addressed custody reference.
    pub blob_ref: CustodyBlobRef,
    /// Lowercase SHA-256 hex digest.
    pub sha256_hex: String,
    /// Exact byte length.
    pub size_bytes: u64,
}

/// Sealed manifest result returned by [`seal_worm_document`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WormSealResult {
    /// Generated manifest identifier.
    pub manifest_id: String,
    /// Target document identifier.
    pub document_id: DocumentId,
    /// BLAKE3 hex digest of the canonical JCS manifest.
    pub manifest_blake3_hex: String,
    /// Inclusive retention horizon date (`None` for open legal hold).
    pub retain_until: Option<BusinessDate>,
    /// Sealed artifact records.
    pub artifacts: Vec<SealedArtifactRecord>,
}

/// Seals `req.artifacts` into immutable WORM custody and records the manifest
/// in `doc_archive_manifest` / `doc_archive_artifact` inside `db`.
pub async fn seal_worm_document<T: DualDbSqlTx>(
    db: &mut T,
    custody: &dyn FileCustodyPort,
    ctx: &TenantCtx,
    req: WormSealRequest,
    today: BusinessDate,
    now_ms: i64,
) -> Result<WormSealResult, ProblemDetails> {
    if req.artifacts.is_empty() {
        return Err(invalid(
            "at least one artifact is required for WORM sealing",
        ));
    }
    db.verify_org(ctx).await?;
    let org = ctx.org_id.as_str();
    let doc = req.document_id.as_str();
    db.lock_entity(org, doc).await?;

    let existing = db
        .query_rows(
            "SELECT retain_until FROM doc_archive_manifest WHERE org_id=$1 AND document_id=$2",
            vec![org.into(), doc.into()],
        )
        .await?;
    if let Some(row) = existing.first() {
        let prior = row
            .os("retain_until")?
            .map(|s| BusinessDate::parse(&s))
            .transpose()
            .map_err(invalid)?;
        guard_mutation(CustodyMutation::CommitNewVersion, prior, today)?;
    }

    let retain_until = RetentionHorizonCalculator::calculate_horizon(
        req.retention_rule,
        req.period_end,
        req.event_date,
    )?;
    let retain_until_secs = RetentionHorizonCalculator::retain_until_epoch_seconds(retain_until)?;
    let hold_mode = RetentionHorizonCalculator::hold_mode(retain_until);

    let mut sealed = Vec::with_capacity(req.artifacts.len());
    for artifact in &req.artifacts {
        if artifact.filename.trim().is_empty() || artifact.bytes.is_empty() {
            return Err(invalid(
                "sealed artifact requires non-empty filename and bytes",
            ));
        }
        let sha = hex::encode(Sha256::digest(&artifact.bytes));
        let idem_key = format!("worm-seal:{org}:{doc}:{sha}");
        let put = custody
            .put_immutable_blob(
                &ctx.org_id,
                &artifact.bytes,
                &artifact.content_type,
                &idem_key,
            )
            .await?;
        custody
            .apply_retention_hold(&ctx.org_id, &put.blob_ref, hold_mode, retain_until_secs)
            .await?;
        let artifact_id = PrefixedUlid::generate("art").map_err(invalid)?.to_string();
        sealed.push(SealedArtifactRecord {
            artifact_id,
            filename: artifact.filename.clone(),
            blob_ref: put.blob_ref,
            sha256_hex: put.sha256_hex,
            size_bytes: put.size_bytes,
        });
    }

    let manifest_id = PrefixedUlid::generate("arm").map_err(invalid)?.to_string();
    let manifest_val = json!({
        "manifestId": manifest_id,
        "orgId": org,
        "documentId": doc,
        "retainUntil": retain_until.map(|d| d.to_string()),
        "artifacts": sealed,
    });
    let manifest_jcs = canonicalize_jcs_value(&manifest_val).map_err(invalid)?;
    let blake3_hex = hex::encode(manifest_blake3(manifest_jcs.as_bytes())?);
    let retain_param: SqlParam = retain_until.map(|d| d.to_string()).into();

    db.execute(
        "INSERT INTO doc_archive_manifest (org_id,id,document_id,manifest_jcs,manifest_blake3,retain_until,created_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7)",
        vec![
            org.into(),
            manifest_id.as_str().into(),
            doc.into(),
            SqlParam::Json(manifest_jcs),
            blake3_hex.as_str().into(),
            retain_param,
            now_ms.into(),
        ],
    )
    .await?;

    for item in &sealed {
        db.execute(
            "INSERT INTO doc_archive_artifact (org_id,id,manifest_id,filename,blob_ref,sha256_hex,size_bytes) VALUES ($1,$2,$3,$4,$5,$6,$7)",
            vec![
                org.into(),
                item.artifact_id.as_str().into(),
                manifest_id.as_str().into(),
                item.filename.as_str().into(),
                item.blob_ref.0.as_str().into(),
                item.sha256_hex.as_str().into(),
                i64::try_from(item.size_bytes).map_err(invalid)?.into(),
            ],
        )
        .await?;
    }

    Ok(WormSealResult {
        manifest_id,
        document_id: req.document_id,
        manifest_blake3_hex: blake3_hex,
        retain_until,
        artifacts: sealed,
    })
}
