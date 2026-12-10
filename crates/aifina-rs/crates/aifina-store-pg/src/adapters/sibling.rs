//! Read scoped identity on the primary and claim launch credentials on the shared control plane.
pub mod attendance;
use crate::{PlacementRouter, TenantPrologueCtx, begin_read_tx};
use aifina_bridges::sibling::{
    Claim, Identity, Placement, RETENTION_MS, VerifiedLaunch, denied, replayed, unavailable,
};
use aifina_core::{ActorId, ProblemDetails};
use aifina_org::tenancy_hierarchy::ExternalSystemCode;
use aifina_store_sqlite::adapters::sibling::identity;
use sqlx::PgPool;

/// Verify that the runtime can operate the migrated cluster registry before enabling the seam.
pub async fn check_registry(cp: &PgPool) -> Result<(), ProblemDetails> {
    let writable: bool = sqlx::query_scalar("SELECT has_table_privilege('aifina_cp.auth_jti_seen','SELECT')
        AND has_table_privilege('aifina_cp.auth_jti_seen','INSERT') AND has_table_privilege('aifina_cp.auth_jti_seen','UPDATE')
        AND has_table_privilege('aifina_cp.auth_jti_seen','DELETE')").fetch_one(cp).await.map_err(unavailable)?;
    writable
        .then_some(())
        .ok_or_else(|| unavailable("sibling registry permissions missing"))
}

/// Resolve the trusted tenant and org against CP placement and live primary metadata.
pub async fn resolve(
    router: &PlacementRouter,
    scope: &Placement,
    launch: &VerifiedLaunch,
    now: i64,
) -> Result<ActorId, ProblemDetails> {
    let org = scope.org_id.as_str();
    if router
        .lookup_tenant_id_for_org(org)
        .await
        .map_err(unavailable)?
        .as_deref()
        != Some(scope.tenant_id.as_str())
    {
        return Err(denied());
    }
    let route = router
        .invalidate_and_reload(org)
        .await
        .map_err(unavailable)?;
    if let Identity::Local(_, _, actor) = launch.identity() {
        return Ok(actor.clone());
    }

    let ctx = TenantPrologueCtx {
        tenant_id: scope.tenant_id.to_string(),
        org_id: org.into(),
        actor_id: "sys:sibling".into(),
        active_persona: "external_auditor".into(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        sandbox: false,
        placement_epoch: route.placement_epoch,
    };
    let mut tx = begin_read_tx(&route.rw_pool, &ctx)
        .await
        .map_err(unavailable)?;
    let mut ids = Vec::new();
    for (kind, key) in identity::keys(scope, &launch.claims().subject_id) {
        let rows = sqlx::query_as::<_, identity::LinkRow>(identity::LINK_SQL)
            .bind(org)
            .bind(kind)
            .bind(key)
            .bind(now)
            .bind(
                ExternalSystemCode::parse(&scope.external_system)
                    .map_err(unavailable)?
                    .as_sql_str(),
            )
            .bind(scope.tenant_id.as_str())
            .fetch_all(tx.conn())
            .await
            .map_err(unavailable)?;
        ids.push(identity::resolve(scope, rows, kind, key, now)?);
    }
    tx.commit().await.map_err(unavailable)?;
    identity::actor(scope, &ids)
}

/// Atomic compare-and-reclaim on the cluster primary key, independent of pod placement.
pub async fn claim(cp: &PgPool, claim: &Claim<'_>, now: i64) -> Result<(), ProblemDetails> {
    let mut tx = cp.begin().await.map_err(unavailable)?;
    const UPSERT: &str = "INSERT INTO aifina_cp.auth_jti_seen
        (jti,expires_at_utc_ms,sibling_policy_epoch,correlation_id) VALUES($1,$2,$3,$4)
        ON CONFLICT(jti) DO UPDATE SET sibling_policy_epoch=excluded.sibling_policy_epoch,
        correlation_id=excluded.correlation_id, expires_at_utc_ms=excluded.expires_at_utc_ms
        WHERE auth_jti_seen.expires_at_utc_ms <= $5";
    let expiry = now
        .checked_add(RETENTION_MS)
        .ok_or_else(|| unavailable("clock overflow"))?;
    let count = sqlx::query(UPSERT)
        .bind(claim.jti)
        .bind(expiry)
        .bind(claim.sibling_policy_epoch.to_string())
        .bind(claim.correlation_id.as_str())
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(unavailable)?
        .rows_affected();
    if count != 1 {
        return Err(replayed());
    }
    sqlx::query(
        "DELETE FROM aifina_cp.auth_jti_seen WHERE jti IN
        (SELECT jti FROM aifina_cp.auth_jti_seen WHERE expires_at_utc_ms <= $1
         ORDER BY expires_at_utc_ms LIMIT 32 FOR UPDATE SKIP LOCKED)",
    )
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(unavailable)?;
    tx.commit().await.map_err(unavailable)
}
