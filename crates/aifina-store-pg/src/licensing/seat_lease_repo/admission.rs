use super::*;
use aifina_ports::{CommandEnvelope, CommandReceipt, QueryPage};
use serde_json::Value;

tokio::task_local! { static GRANT:Option<SeatLeaseGrant>; }

/// Bind the caller's capability outside the command payload, outbox and receipt fingerprint.
pub async fn with_seat_grant<F: Future>(grant: Option<SeatLeaseGrant>, f: F) -> F::Output {
    GRANT.scope(grant, f).await
}

fn current_grant() -> Result<SeatLeaseGrant, ProblemDetails> {
    GRANT
        .try_with(Clone::clone)
        .ok()
        .flatten()
        .ok_or_else(invalid)
}

pub(crate) async fn verify_write_admission(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
) -> Result<(), PgStoreError> {
    let grant = current_grant().map_err(PgStoreError::LicenseProblem)?;
    Seats {
        tx,
        ctx,
        license: None,
    }
    .verify_write_admission(&grant)
    .await
    .map_err(PgStoreError::LicenseProblem)
}

pub(crate) async fn list(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
) -> Result<QueryPage, PgStoreError> {
    let rows = Seats {
        tx,
        ctx,
        license: None,
    }
    .list_active_seats()
    .await
    .map_err(PgStoreError::LicenseProblem)?;
    Ok(QueryPage {
        data: serde_json::json!(rows),
        next_cursor: None,
    })
}

fn decode<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, ProblemDetails> {
    serde_json::from_value(v).map_err(|_| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", "Invalid seat request")
            .with_status(422)
    })
}

pub(crate) async fn dispatch(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    store: &PgEntitlementStore,
    cmd: CommandEnvelope,
) -> Result<CommandReceipt, ProblemDetails> {
    let mut repo = Seats {
        tx,
        ctx,
        license: Some(store),
    };
    let port: &mut dyn SeatLeasePort = &mut repo;
    let data = match cmd.command_key.as_str() {
        "lic.seat.acquire" => serde_json::json!(port.acquire_seat(decode(cmd.payload)?).await?),
        "lic.seat.heartbeat" => serde_json::json!(port.heartbeat_seat(current_grant()?).await?),
        "lic.seat.release" => {
            port.release_seat(current_grant()?).await?;
            serde_json::json!({"released":true})
        }
        "lic.seat.evict" => {
            let lease = PrefixedUlid::parse_with_prefix(
                "lse",
                cmd.payload["leaseId"].as_str().ok_or_else(invalid)?,
            )
            .map_err(|_| invalid())?;
            port.force_evict_seat(lease).await?;
            serde_json::json!({"status":"soft_evict_pending","clientGraceWindow":900})
        }
        _ => return Err(invalid()),
    };
    Ok(CommandReceipt {
        cmd_receipt_id: aifina_core::CommandReceiptId::generate(),
        status_code: 200,
        data,
        idempotency_replayed: false,
    })
}
