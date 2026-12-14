//! Native receipt ownership spans the independent TX1 and sealed writer TX2.
use super::{denied, invalid};
use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::CommandEnvelope;
use rusqlite::{Connection, OptionalExtension, params};

/// Acquire or rotate an expired lease. Completed operations subsequently replay the native receipt.
pub fn claim(
    db: &Connection,
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    now: i64,
) -> Result<String, ProblemDetails> {
    let hash = cmd.payload["fingerprint"].as_str().ok_or_else(denied)?;
    let lease = CommandReceiptId::generate().to_string();
    let org = ctx.org_id.as_str();
    let changed=db.execute("INSERT INTO cmd_receipt(id,org_id,command_type,idempotency_key,payload_sha256,status,lease_token,lease_until_epoch_secs,created_at,updated_at)
      VALUES(?1,?2,?3,?4,?5,'IN_PROGRESS',?6,?7+30,?8,?8)
      ON CONFLICT(org_id,idempotency_key) DO UPDATE SET lease_token=excluded.lease_token,lease_until_epoch_secs=excluded.lease_until_epoch_secs,updated_at=excluded.updated_at
      WHERE cmd_receipt.status='IN_PROGRESS' AND cmd_receipt.lease_until_epoch_secs<=?7 AND cmd_receipt.payload_sha256=?5 AND cmd_receipt.command_type=?3",params![ctx.correlation_id.as_str(),org,cmd.command_key,cmd.idempotency_key,hash,lease,now/1000,now]).map_err(invalid)?;
    if changed == 0 {
        let complete=db.query_row("SELECT status FROM cmd_receipt WHERE org_id=?1 AND idempotency_key=?2 AND payload_sha256=?3 AND command_type=?4",params![org,cmd.idempotency_key,hash,cmd.command_key],|r|r.get::<_,String>(0)).optional().map_err(invalid)?;
        if complete.as_deref() != Some("COMPLETED") {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.in_flight",
                "Receipt already claimed or fingerprint changed",
            )
            .with_status(409)
            .with_hint("Retry using the original request."));
        }
    }
    Ok(lease)
}
/// Consume ownership in the same writer transaction as the journal and authority seal.
pub fn finish(
    db: &Connection,
    ctx: &TenantCtx,
    key: &str,
    token: &str,
    result: &str,
    now: i64,
) -> Result<(), ProblemDetails> {
    let changed=db.execute("UPDATE cmd_receipt SET status='COMPLETED',result_json=?4,status_code=200,updated_at=?5 WHERE org_id=?1 AND idempotency_key=?2 AND lease_token=?3 AND lease_until_epoch_secs>?6 AND status='IN_PROGRESS'",params![ctx.org_id.as_str(),key,token,result,now,now/1000]).map_err(invalid)?;
    super::require_single_decision(changed.try_into().map_err(invalid)?)
}
