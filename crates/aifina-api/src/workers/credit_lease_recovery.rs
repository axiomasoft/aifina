//! Periodic `ControLLM` AI credit lease `EXPIRE_RELEASE` recovery worker.

use std::sync::Arc;
use std::time::Duration;

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::router::ApiState;

/// Default sweep interval (`30s`) for releasing expired `RESERVED` AI credit leases.
pub const DEFAULT_CREDIT_LEASE_SWEEP_INTERVAL: Duration = Duration::from_secs(30);

/// Spawns background worker running `EXPIRE_RELEASE` across Control Plane & pod shards
/// until `shutdown_token` cancels.
#[must_use]
pub fn spawn_credit_lease_recovery_worker(
    state: Arc<ApiState>,
    shutdown_token: CancellationToken,
    interval: Duration,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = shutdown_token.cancelled() => {
                    tracing::info!("ControLLM credit lease recovery worker stopped cleanly");
                    break;
                }
                _ = ticker.tick() => {
                    if let Some(ref store) = state.entitlement_store {
                        match store.assistant_recovery_contexts().await {
                            Ok(contexts)=>for ctx in contexts{
                                if let Err(p)=crate::copilots::assistant_provider::recover(&crate::mcp::McpServices::from_state(&state),&ctx).await{
                                    tracing::warn!(org=%ctx.org_id, code=%p.code,"Assistant recovery query failed");
                                }
                            },
                            Err(p)=>tracing::warn!(code=%p.code,"Assistant placement lookup failed")
                        }
                        match store.expire_release_stale_credit_leases().await {
                            Ok(n) if n > 0 => {
                                tracing::info!(released = n, "EXPIRE_RELEASE reclaimed stale AI credit leases");
                            }
                            Ok(_) => {}
                            Err(prob) => {
                                tracing::warn!(code = %prob.code, detail = %prob.detail, "ControLLM credit lease recovery pass failed");
                            }
                        }
                    }
                }
            }
        }
    })
}
