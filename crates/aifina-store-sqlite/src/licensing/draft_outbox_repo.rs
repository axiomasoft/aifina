//! Native local-only draft recovery. Replay restores editor data, never posts business commands.
use crate::standalone_db_opener::LocalImmediateTx;
use aifina_core::{
    PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string, scan_json_strict,
};
use rusqlite::OptionalExtension;

fn error(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string()).with_status(503)
}

/// Persist one immutable revision during the local grace window after soft eviction.
pub fn autosave(
    tx: &LocalImmediateTx,
    ctx: &TenantCtx,
    key: &str,
    draft: &str,
    evicted_at: i64,
    now: i64,
) -> Result<(), ProblemDetails> {
    if !matches!(now.checked_sub(evicted_at), Some(0..900)) {
        return Err(
            ProblemDetails::from_code("DRAFT_GRACE_EXPIRED", "Draft grace window expired")
                .with_status(403),
        );
    }
    let invalid = || {
        ProblemDetails::from_code("aifina.validation.invalid_payload", "Invalid local draft")
            .with_status(422)
    };
    scan_json_strict(draft.as_bytes()).map_err(|_| invalid())?;
    let value: serde_json::Value = serde_json::from_str(draft).map_err(|_| invalid())?;
    let payload = canonicalize_jcs_string(&value).map_err(|_| invalid())?;
    let count=tx.conn().map_err(error)?.execute("INSERT INTO client_draft_outbox
        (draft_id,tenant_id,org_id,principal_id,idempotency_key,payload_jcs,saved_at)
        VALUES(?1,?2,?3,?4,?5,?6,?7)
        ON CONFLICT(tenant_id,org_id,principal_id,idempotency_key) DO UPDATE SET payload_jcs=excluded.payload_jcs
        WHERE client_draft_outbox.payload_jcs=excluded.payload_jcs",
        (PrefixedUlid::generate("drf").map_err(error)?.as_str(),ctx.tenant_id.as_str(),ctx.org_id.as_str(),ctx.actor_id.as_str(),key,payload,now)).map_err(error)?;
    if count == 0 {
        return Err(ProblemDetails::from_code(
            "DRAFT_CONFLICT",
            "Draft revision has different content",
        )
        .with_status(409));
    }
    Ok(())
}

/// Consume once in the same local transaction as the editor restore. Rollback leaves it pending.
pub fn replay(
    tx: &LocalImmediateTx,
    ctx: &TenantCtx,
    key: &str,
    now: i64,
) -> Result<Option<String>, ProblemDetails> {
    tx.conn().map_err(error)?.query_row("UPDATE client_draft_outbox SET replayed_at=?5
         WHERE tenant_id=?1 AND org_id=?2 AND principal_id=?3 AND idempotency_key=?4 AND replayed_at IS NULL
         RETURNING payload_jcs",(ctx.tenant_id.as_str(),ctx.org_id.as_str(),ctx.actor_id.as_str(),key,now),|r|r.get(0)).optional().map_err(error)
}

#[cfg(test)]
#[path = "draft_recovery.rs"]
mod tests;
