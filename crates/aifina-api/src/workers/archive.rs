//! Daily consumption of due evidence for operator-provisioned archive service identities.
use aifina_core::{ActorKind, CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::PgCommandBus;
use aifina_store_sqlite::engines::archive::restamp::DRAIN;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub(crate) fn start(bus: PgCommandBus, stop: CancellationToken) -> Result<(), ProblemDetails> {
    let Some(path) = std::env::var_os("AIFINA_ARCHIVE_WORKER_IDENTITIES") else {
        return Ok(());
    };
    let config = std::fs::read(path)
        .map_err(|e| ProblemDetails::from_code("aifina.archive.config", e.to_string()))?;
    let identities: Vec<TenantCtx> = serde_json::from_slice(&config)
        .map_err(|e| ProblemDetails::from_code("aifina.archive.config", e.to_string()))?;
    if identities
        .iter()
        .any(|c| c.actor_kind != ActorKind::Service || c.visible_direction_ids != "*")
    {
        return Err(ProblemDetails::from_code(
            "aifina.archive.config",
            "an organization-wide service identity is required",
        ));
    }
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(86_400));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {()=stop.cancelled()=>break,_=tick.tick()=>{}}
            for identity in &identities {
                for _ in 0..100 {
                    if stop.is_cancelled() {
                        return;
                    }
                    let mut ctx = identity.clone();
                    ctx.correlation_id = CommandReceiptId::generate();
                    let command = CommandEnvelope {
                        command_key: DRAIN.into(),
                        idempotency_key: ctx.correlation_id.to_string(),
                        payload: serde_json::json!({}),
                    };
                    match bus.dispatch(&ctx, command).await {
                        Ok(r) if r.data.get("data").unwrap_or(&r.data)["processed"] == 1 => {}
                        Ok(_) => break,
                        Err(p) => {
                            tracing::warn!(org=%ctx.org_id,code=%p.code,"archive timestamp pending");
                            break;
                        }
                    }
                }
            }
        }
    });
    Ok(())
}
