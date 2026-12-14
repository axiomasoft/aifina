use aifina_core::TenantCtx;
use aifina_store_pg::{PgPool, PlacementFreezeState, PlacementRouter, PodRoute, PodTierKind};
use std::sync::Arc;

pub(super) fn placement_in(
    pool: &PgPool,
    contexts: &[&TenantCtx],
    db: &str,
) -> Arc<PlacementRouter> {
    let router = Arc::new(PlacementRouter::new_empty());
    router.register_pod_pools(db, pool.clone(), pool.clone());
    for c in contexts {
        router.seed_l1_route(PodRoute {
            org_id: c.org_id.to_string(),
            pod_id: db.into(),
            db_name: db.into(),
            tier_kind: PodTierKind::DedicatedDb,
            placement_epoch: 1,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: pool.clone(),
            ro_pool: pool.clone(),
        });
    }
    router
}
