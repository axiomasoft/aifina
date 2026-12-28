//! `org_placement` (`placement_epoch`) guard for `CommandBus` writes.
use aifina_core::{ProblemDetails as P, TenantCtx};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use std::{future::Future, sync::Arc};
use aifina_store_pg::{PgPool, PlacementRouter, TenantPodRepo};
tokio::task_local! { static EXPECTED_EPOCH: i64; }
/// Scopes expected `placement_epoch` for downstream [`PlacementGuardCommandBus`] writes.
pub async fn with_expected_placement_epoch<F: Future>(epoch: i64, fut: F) -> F::Output {
    EXPECTED_EPOCH.scope(epoch, fut).await
}
type Bus = Arc<dyn CommandBus>;
type Rtr = Option<Arc<PlacementRouter>>;
/// [`CommandBus`] decorator enforcing `org_placement` (`placement_epoch`) on every write.
pub struct PlacementGuardCommandBus(Bus, Rtr, Option<PgPool>);
impl PlacementGuardCommandBus {
    /// Wraps `inner` with an `org_placement` epoch guard.
    #[must_use]
    pub fn new(i: Bus, r: Rtr, cp: Option<PgPool>) -> Self {
        Self(i, r, cp)
    }
}
type Fut<'a> = BoxFuture<'a, Result<CommandReceipt, P>>;
impl CommandBus for PlacementGuardCommandBus {
    fn dispatch<'a>(&'a self, ctx: &'a TenantCtx, cmd: CommandEnvelope) -> Fut<'a> {
        Box::pin(async move {
            let org = ctx.org_id.as_str();
            let c = self.1.as_ref().and_then(|r| r.cached_placement_epoch(org));
            let tl = EXPECTED_EPOCH.try_with(|v| *v).ok();
            let exp = tl.or(c).or(cmd.payload["placementEpoch"].as_i64());
            let cp = self
                .2
                .as_ref()
                .or_else(|| self.1.as_ref()?.cp_pool())
                .cloned();
            if let Some(pool) = cp
                && let Some(rec) = TenantPodRepo::get_org_placement(&pool, org)
                    .await
                    .map_err(|e| e.to_problem_details())?
            {
                let (live, st) = (rec.placement_epoch, rec.freeze_state.as_str());
                if st != "ACTIVE" || exp.is_some_and(|e| live != e) {
                    self.1.iter().for_each(|r| r.invalidate(org));
                    let m = format!("PLACEMENT_EPOCH_MISMATCH: {org} {st} live={live}");
                    return Err(P::from_code("aifina.sys.placement_fenced", m).with_status(409));
                }
                if let Some(router) = self.1.as_ref()
                    && !router.is_route_boot_verified(org, &rec.pod_id, live)
                {
                    router.invalidate(org);
                    let m = format!(
                        "PLACEMENT_UNVERIFIED_ROUTE: {org} pod={} live={live} requires external-anchor verification",
                        rec.pod_id
                    );
                    return Err(P::from_code("aifina.sys.placement_fenced", m).with_status(409));
                }
            }
            self.0.dispatch(ctx, cmd).await
        })
    }
}
