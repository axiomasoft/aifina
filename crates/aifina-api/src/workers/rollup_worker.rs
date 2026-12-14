//! Publish bounded tenant-local batches after boot admission.
use crate::ApiState;
use std::{sync::Arc, time::Duration};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Run one batch per placed tenant on each tick until server shutdown.
pub fn spawn(state: Arc<ApiState>, pod: Option<String>, stop: CancellationToken) -> JoinHandle<()> {
    tokio::spawn(async move {
        let Some(router) = &state.placement_router else {
            return;
        };
        let mut ticks = tokio::time::interval(Duration::from_secs(5));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! { _=stop.cancelled()=>break, _=ticks.tick()=>{} }
            match router.list_placed_orgs(pod.as_deref()).await {
                Ok(places) => {
                    for (tenant, org, epoch) in places {
                        if stop.is_cancelled() {
                            return;
                        }
                        if let Err(error) = aifina_store_pg::adapters::journal::analytics::compact(
                            router, tenant, org, epoch,
                        )
                        .await
                        {
                            tracing::warn!(code = %error.to_problem_details().code, "turnover compaction failed");
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(code = %error.to_problem_details().code, "could not enumerate turnover placements")
                }
            }
        }
    })
}
