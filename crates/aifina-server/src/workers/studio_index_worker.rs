//! Drain tenant-local Studio index jobs outside publication transactions.
use futures_util::{StreamExt, stream};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

pub(crate) fn spawn(
    state: Arc<aifina_api::ApiState>,
    pod: Option<String>,
    stop: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Some(router) = &state.placement_router else {
            return;
        };
        loop {
            tokio::select! {_=stop.cancelled()=>return, _=tokio::time::sleep(Duration::from_secs(5))=>{}}
            match router.list_placed_orgs(pod.as_deref()).await {
                Ok(places) => {
                    let drain = stream::iter(places).for_each_concurrent(
                        4,
                        |(tenant, org, epoch)| async move {
                            if let Err(e) =
                                aifina_store_pg::adapters::metadata::studio_index::build(
                                    router, tenant, org, epoch,
                                )
                                .await
                            {
                                tracing::warn!(error=%e,"Studio index job pending retry");
                            }
                        },
                    );
                    tokio::select! { _ = stop.cancelled() => return, _ = drain => {} }
                }
                Err(e) => tracing::warn!(error=%e,"Studio placement listing failed"),
            }
        }
    })
}
