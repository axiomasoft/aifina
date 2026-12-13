//! A signed WORM audit entry pins the verified dossier before the receipt transaction.
//! Only the request digest and decision are retained here, never the deal or the PDF.
use aifina_core::{
    ProblemDetails, TenantCtx, canonicalize_jcs_bytes, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ports::{CommandEnvelope, FileCustodyPort, QueryRequest, SemanticQuery};
use aifina_store_sqlite::{
    adapters::{
        hitl::{denied, invalid},
        legal_evidence,
    },
    engines::art54_1_ru_registries::{RegistryHost, dossier::Completed},
    licensing::SqliteEntitlementStore,
};
use ed25519_dalek::{Signature, Signer};
use serde_json::{Value, json};
use std::sync::Arc;

/// One immutable seal per organization and request key, including simultaneous retries.
pub const PIN: &str = "INSERT INTO sys_audit_record
    (org_id,id,created_at,actor_kind,actor_id,action,object_type,object_id,new_json,correlation_id)
    VALUES($1,$2,$3,$4,$5,'diligence.sealed','dossier',$6,$7,$8) ON CONFLICT DO NOTHING";
/// Load only a seal in the caller's organization.
pub const LOAD: &str = "SELECT new_json FROM sys_audit_record
    WHERE org_id=$1 AND id=$2 AND action='diligence.sealed' AND object_type='dossier'";

/// Reuse verified custody on a retry. The callback commits a seal and returns the
/// winner, or just reads it when no new seal is supplied.
pub async fn prepare<F: Future<Output = Result<Option<String>, ProblemDetails>> + Send>(
    query: &dyn SemanticQuery,
    custody: &dyn FileCustodyPort,
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    host: impl FnOnce() -> Result<Arc<RegistryHost>, ProblemDetails>,
    now: i64,
    audit: impl Fn(String, Option<(String, String)>) -> F + Send,
) -> Result<Option<Completed>, ProblemDetails> {
    if cmd.command_key != legal_evidence::REFRESH {
        return Ok(None);
    }
    let payload = &cmd.payload;
    let scope = (
        &ctx.tenant_id,
        &ctx.org_id,
        &cmd.command_key,
        &cmd.idempotency_key,
    );
    let id = SqliteEntitlementStore::deterministic_ulid(
        "aud",
        &jcs_sha256_hex(&scope).map_err(invalid)?,
    );
    let digest = jcs_sha256_hex(payload).map_err(invalid)?;
    let (raw, registry) = if let Some(row) = audit(id.clone(), None).await? {
        // Check the party binding and committed replay before requiring a live signer.
        let filters = json!({
            "key":cmd.idempotency_key,"party_id":payload["party_id"],"digest":digest
        });
        let page = query
            .execute(
                ctx,
                QueryRequest {
                    view_key: legal_evidence::REQUEST.into(),
                    limit: 1,
                    cursor: None,
                    filters,
                },
            )
            .await?;
        if page.data["completed"] == true {
            return Ok(None);
        }
        (row, host()?)
    } else {
        let mut signer = None;
        let prepared = legal_evidence::prepare(
            query,
            custody,
            ctx,
            cmd,
            payload,
            || {
                let h = host()?;
                signer = Some(h.clone());
                Ok(h)
            },
            now,
        )
        .await?;
        let Some(check) = prepared else {
            return Ok(None);
        };
        let mut decision = serde_json::to_value(&check).map_err(invalid)?;
        decision.as_object_mut().ok_or_else(denied)?.remove("deal");
        let bytes = canonicalize_jcs_bytes(&(&scope, &digest, &decision)).map_err(invalid)?;
        let registry = signer.ok_or_else(denied)?;
        let signature = registry.signer.sign(&bytes);
        let row = canonicalize_jcs_string(&json!({
            "digest":digest, "decision":decision, "signature":hex::encode(signature.to_bytes())
        }))
        .map_err(invalid)?;
        let winner = audit(id, Some((check.id.to_string(), row)))
            .await?
            .ok_or_else(denied)?;
        (winner, registry)
    };
    let row: Value = serde_json::from_str(&raw).map_err(invalid)?;
    let mut decision = row["decision"].clone();
    let signature =
        hex::decode(row["signature"].as_str().ok_or_else(denied)?).map_err(|_| denied())?;
    let bytes = canonicalize_jcs_bytes(&(&scope, &row["digest"], &decision)).map_err(invalid)?;
    registry
        .signer
        .verifying_key()
        .verify_strict(
            &bytes,
            &Signature::from_slice(&signature).map_err(|_| denied())?,
        )
        .map_err(|_| denied())?;
    if row["digest"] != digest {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.payload_mismatch",
            "Conflicting sealed request",
        )
        .with_status(409));
    }
    decision["deal"] = payload.clone();
    let check: Completed = serde_json::from_value(decision).map_err(invalid)?;
    let proof = custody
        .verify_custody_integrity(&ctx.org_id, &check.dossier_ref)
        .await?;
    if !proof.intact
        || proof.blob_ref != check.dossier_ref
        || check.dossier_ref.0 != format!("vault://sha256/{}", proof.actual_sha256_hex)
    {
        return Err(denied());
    }
    Ok(Some(check))
}
