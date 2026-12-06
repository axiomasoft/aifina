//! `PlacementRouter`: L1 route hint cache (`placement_epoch`), fenced write execution
//! (`SQLSTATE 55000 AXIOMA_PLACEMENT_FENCED` rollback + invalidate + reload), post-commit
//! WAL LSN watermark tracking, and PG 19 `WAIT FOR LSN` (`MODE 'standby_replay'`) with
//! transparent primary fallback.

use std::collections::HashMap;
use std::sync::RwLock;

use aifina_core::TenantCtx;
use aifina_ports::BoxFuture;
use sqlx::pool::PoolConnection;
use sqlx::{AssertSqlSafe, PgPool, Postgres};

use crate::control_plane::{PodTierKind, TenantPodRepo};
use crate::pool_factory::{DataPlanePoolFactory, PgStoreError, PoolFactoryConfig, PoolProfile};
use crate::tenant_tx::{
    TenantPrologueCtx, TenantTx, begin_read_tx_on_conn, begin_write_tx, capture_post_commit_wal_lsn,
};
use crate::token_bucket::{HARD_MAX_WAIT_MS_PER_ORG, PerOrgTokenBucket};

/// Default OLTP read-after-write `WAIT FOR LSN` timeout (`500 ms`, `ADR-009`, `P2.1 §3`).
pub const DEFAULT_WAIT_FOR_LSN_TIMEOUT_MS: u32 = 500;

/// Placement freeze state mirrored from `aifina_cp.cp_tenant_placement.freeze_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementFreezeState {
    /// Normal active read-write placement.
    Active,
    /// Write-fenced during cutover migration.
    MigratingFenced,
    /// Evacuated to another pod.
    Evacuated,
    /// Archived read-only.
    Archived,
}

impl PlacementFreezeState {
    /// Parses SQL `freeze_state` string.
    pub fn from_sql_str(s: &str) -> Result<Self, PgStoreError> {
        match s {
            "ACTIVE" => Ok(Self::Active),
            "MIGRATING_FENCED" => Ok(Self::MigratingFenced),
            "EVACUATED" => Ok(Self::Evacuated),
            "ARCHIVED" => Ok(Self::Archived),
            other => Err(PgStoreError::Backend(format!(
                "unknown placement freeze_state `{other}`"
            ))),
        }
    }
}

/// Resolved organization data-plane route cached in L1.
#[derive(Debug, Clone)]
pub struct PodRoute {
    /// Organization ID (`org_...`).
    pub org_id: String,
    /// Assigned pod ID.
    pub pod_id: String,
    /// Tier (`SHARED_POD` vs `DedicatedDb`).
    pub tier_kind: PodTierKind,
    /// Database name on the pod.
    pub db_name: String,
    /// Cached placement epoch hint.
    pub placement_epoch: i64,
    /// Cached freeze state.
    pub freeze_state: PlacementFreezeState,
    /// Odyssey RW / primary pool (`aifina_runtime`).
    pub rw_pool: PgPool,
    /// Dedicated Odyssey RO standby pool (`aifina_runtime`, for top-level `WAIT FOR LSN`).
    pub ro_pool: PgPool,
}

/// Which physical endpoint served a consistent read request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadRouteTarget {
    /// Served from standby replica after `WAIT FOR LSN` returned `'success'`.
    StandbyReplica,
    /// Served from primary RW endpoint after standby `timeout`, `not in recovery`, or error.
    PrimaryFallback,
}

/// Validates strict PostgreSQL `pg_lsn` syntax (`^[0-9A-Fa-f]{1,8}/[0-9A-Fa-f]{1,8}$`).
#[must_use]
pub fn parse_valid_pg_lsn(lsn: &str) -> Option<(u32, u32)> {
    let (hi_s, lo_s) = lsn.split_once('/')?;
    if !(1..=8).contains(&hi_s.len()) || !(1..=8).contains(&lo_s.len()) {
        return None;
    }
    let hi = u32::from_str_radix(hi_s, 16).ok()?;
    let lo = u32::from_str_radix(lo_s, 16).ok()?;
    Some((hi, lo))
}

/// Normalizes a PostgreSQL 19.0 WAL LSN against the 8 KiB WAL page-boundary bug (`v2/05 §5.1`).
///
/// If `(lsn % 8192) == 0`, advances the offset by 1 byte so `WAIT FOR LSN` never stalls on an
/// empty page header boundary.
#[must_use]
pub fn normalize_pg19_wal_lsn(lsn: &str) -> Option<String> {
    let (hi, lo) = parse_valid_pg_lsn(lsn)?;
    let full = (u64::from(hi) << 32) | u64::from(lo);
    let adjusted = if full.is_multiple_of(8192) {
        full.saturating_add(1)
    } else {
        full
    };
    let adj_hi = u32::try_from(adjusted >> 32).unwrap_or(hi);
    let adj_lo = u32::try_from(adjusted & 0xFFFF_FFFF).unwrap_or(lo);
    Some(format!("{adj_hi:X}/{adj_lo:X}"))
}

/// Acquires a consistent read connection for `min_commit_lsn`:
/// - On `ro_pool`, issues top-level `WAIT FOR LSN '<lsn>' WITH (MODE 'standby_replay', TIMEOUT '<timeout_ms>ms', NO_THROW);`
///   strictly BEFORE `BEGIN`.
/// - Returns `StandbyReplica` ONLY if `WAIT FOR LSN` returns `'success'`.
/// - On `'timeout'`, `'not in recovery'`, invalid LSN, or RO error, transparently falls back to `rw_pool` (`PrimaryFallback`).
pub async fn acquire_consistent_ro_or_primary(
    ro_pool: &PgPool,
    rw_pool: &PgPool,
    min_commit_lsn: Option<&str>,
    timeout_ms: u32,
) -> Result<(PoolConnection<Postgres>, ReadRouteTarget), PgStoreError> {
    if let Some(raw_lsn) = min_commit_lsn
        && let Some(lsn) = normalize_pg19_wal_lsn(raw_lsn)
        && let Ok(mut ro_conn) = ro_pool.acquire().await
    {
        // Strictly top-level BEFORE BEGIN (PG 19 forbids WAIT FOR LSN inside a transaction block).
        let wait_sql = format!(
            "WAIT FOR LSN '{lsn}' WITH (MODE 'standby_replay', TIMEOUT '{timeout_ms}ms', NO_THROW);"
        );
        let status: Result<String, _> = sqlx::query_scalar(AssertSqlSafe(wait_sql))
            .fetch_one(&mut *ro_conn)
            .await;
        if matches!(status.as_deref(), Ok("success")) {
            return Ok((ro_conn, ReadRouteTarget::StandbyReplica));
        }
        drop(ro_conn);
    }

    let rw_conn = rw_pool
        .acquire()
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    Ok((rw_conn, ReadRouteTarget::PrimaryFallback))
}

/// Placement router maintaining an L1 `OrgId -> PodRoute` hint cache, post-commit WAL LSN
/// watermarks, and automatic Control Plane reload on `55000 AXIOMA_PLACEMENT_FENCED`.
pub struct PlacementRouter {
    cp_pool: Option<PgPool>,
    l1_routes: RwLock<HashMap<String, PodRoute>>,
    pod_pools: RwLock<HashMap<String, (PgPool, PgPool)>>,
    watermarks: RwLock<HashMap<String, String>>,
}

impl PlacementRouter {
    /// Creates a `PlacementRouter` backed by a Control Plane `PgPool`.
    #[must_use]
    pub fn with_control_plane(cp_pool: PgPool) -> Self {
        Self {
            cp_pool: Some(cp_pool),
            l1_routes: RwLock::new(HashMap::new()),
            pod_pools: RwLock::new(HashMap::new()),
            watermarks: RwLock::new(HashMap::new()),
        }
    }

    /// Creates a `PlacementRouter` with pre-registered routes/pools (for E2E tests or static single-pod wiring).
    #[must_use]
    pub fn new_empty() -> Self {
        Self {
            cp_pool: None,
            l1_routes: RwLock::new(HashMap::new()),
            pod_pools: RwLock::new(HashMap::new()),
            watermarks: RwLock::new(HashMap::new()),
        }
    }

    /// Pre-registers `(rw_pool, ro_pool)` for `pod_id` (used in tests or pre-warmed pod pools).
    pub fn register_pod_pools(&self, pod_id: impl Into<String>, rw_pool: PgPool, ro_pool: PgPool) {
        if let Ok(mut guard) = self.pod_pools.write() {
            guard.insert(pod_id.into(), (rw_pool, ro_pool));
        }
    }

    /// Seeds or updates an L1 route hint directly (e.g., to test stale-epoch fencing recovery).
    pub fn seed_l1_route(&self, route: PodRoute) {
        if let Ok(mut guard) = self.l1_routes.write() {
            guard.insert(route.org_id.clone(), route);
        }
    }

    /// Invalidates the L1 cached route for `org_id`.
    pub fn invalidate(&self, org_id: &str) {
        if let Ok(mut guard) = self.l1_routes.write() {
            guard.remove(org_id);
        }
    }

    /// Records a normalized post-commit WAL LSN watermark for `org_id`.
    pub fn record_post_commit_lsn(&self, org_id: &str, lsn: &str) {
        if let Some(norm) = normalize_pg19_wal_lsn(lsn)
            && let Ok(mut guard) = self.watermarks.write()
        {
            guard.insert(org_id.to_owned(), norm);
        }
    }

    /// Returns the latest normalized post-commit WAL LSN watermark for `org_id`, if any.
    #[must_use]
    pub fn latest_post_commit_lsn(&self, org_id: &str) -> Option<String> {
        self.watermarks
            .read()
            .ok()
            .and_then(|g| g.get(org_id).cloned())
    }

    /// Resolves `org_id` from L1 cache or Control Plane (`aifina_cp`).
    ///
    /// Fails closed if the route is unavailable or `freeze_state != Active`.
    pub async fn resolve(&self, org_id: &str) -> Result<PodRoute, PgStoreError> {
        if let Ok(guard) = self.l1_routes.read()
            && let Some(cached) = guard.get(org_id)
        {
            if cached.freeze_state != PlacementFreezeState::Active {
                return Err(PgStoreError::PlacementFenced(format!(
                    "org `{org_id}` cached freeze_state is {:?}",
                    cached.freeze_state
                )));
            }
            return Ok(cached.clone());
        }
        self.reload_from_control_plane(org_id).await
    }

    /// Invalidates L1 cache for `org_id` and reloads from Control Plane (`aifina_cp`).
    pub async fn invalidate_and_reload(&self, org_id: &str) -> Result<PodRoute, PgStoreError> {
        self.invalidate(org_id);
        self.reload_from_control_plane(org_id).await
    }

    async fn reload_from_control_plane(&self, org_id: &str) -> Result<PodRoute, PgStoreError> {
        let Some(cp) = &self.cp_pool else {
            return Err(PgStoreError::PlacementFenced(format!(
                "control plane unavailable while reloading route for org `{org_id}`"
            )));
        };
        let rec = TenantPodRepo::get_org_placement(cp, org_id)
            .await?
            .ok_or_else(|| {
                PgStoreError::PlacementFenced(format!("org `{org_id}` has no placement record"))
            })?;

        let freeze_state = PlacementFreezeState::from_sql_str(&rec.freeze_state)?;
        if freeze_state != PlacementFreezeState::Active {
            return Err(PgStoreError::PlacementFenced(format!(
                "org `{org_id}` control-plane freeze_state is {:?}",
                freeze_state
            )));
        }

        let (rw_pool, ro_pool) = self
            .get_or_connect_pod_pools(
                &rec.pod_id,
                &rec.odyssey_rw_endpoint,
                &rec.odyssey_ro_endpoint,
            )
            .await?;

        let route = PodRoute {
            org_id: rec.org_id,
            pod_id: rec.pod_id,
            tier_kind: rec.tier_kind,
            db_name: rec.db_name,
            placement_epoch: rec.placement_epoch,
            freeze_state,
            rw_pool,
            ro_pool,
        };

        if let Ok(mut guard) = self.l1_routes.write() {
            guard.insert(org_id.to_owned(), route.clone());
        }
        Ok(route)
    }

    async fn get_or_connect_pod_pools(
        &self,
        pod_id: &str,
        rw_dsn: &str,
        ro_dsn: &str,
    ) -> Result<(PgPool, PgPool), PgStoreError> {
        if let Ok(guard) = self.pod_pools.read()
            && let Some((rw, ro)) = guard.get(pod_id)
        {
            return Ok((rw.clone(), ro.clone()));
        }

        let rw_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: rw_dsn.to_owned(),
            profile: PoolProfile::HttpOltp,
            max_connections: 48,
            acquire_timeout_ms: 2_000,
            enable_migrations: false,
        })
        .await?;

        let ro_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: ro_dsn.to_owned(),
            profile: PoolProfile::ReadOnlyStandby,
            max_connections: 32,
            acquire_timeout_ms: 1_500,
            enable_migrations: false,
        })
        .await?;

        if let Ok(mut guard) = self.pod_pools.write() {
            guard.insert(pod_id.to_owned(), (rw_pool.clone(), ro_pool.clone()));
        }
        Ok((rw_pool, ro_pool))
    }

    /// Executes a write operation inside a fenced [`TenantTx`]:
    /// 1. Resolves route via L1 hint (fails closed if unavailable/fenced -> 0 writes).
    /// 2. Acquires `PerOrgTokenBucket` permit on `SHARED_POD` and holds it through commit.
    /// 3. Runs `TenantTx` (1-RTT 8-GUC + `pg_advisory_xact_lock_shared` + `assert_write_admission`).
    /// 4. On `55000 AXIOMA_PLACEMENT_FENCED`, rolls back, invalidates L1, reloads from CP, and
    ///    retries once if reloaded route is `ACTIVE` (or fails closed with 0 writes).
    /// 5. Captures post-commit normalized WAL watermark via `axioma.wal_insert_end_lsn()`.
    pub async fn execute_fenced_write<T, F>(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        visible_direction_ids: &str,
        read_sensitive: bool,
        op: F,
    ) -> Result<(T, Option<String>), PgStoreError>
    where
        F: for<'tx, 'conn> FnMut(
            &'tx mut TenantTx<'conn>,
        ) -> BoxFuture<'tx, Result<T, PgStoreError>>,
    {
        self.execute_fenced_write_inner(
            ctx,
            Some(admission),
            visible_direction_ids,
            read_sensitive,
            op,
        )
        .await
    }

    /// Executes a fenced [`TenantTx`] write when the caller (e.g. HTTP admission middleware)
    /// already holds the shared-pod [`PerOrgTokenBucket`] permit for the transaction lifetime.
    pub async fn execute_fenced_write_pre_admitted<T, F>(
        &self,
        ctx: &TenantCtx,
        visible_direction_ids: &str,
        read_sensitive: bool,
        op: F,
    ) -> Result<(T, Option<String>), PgStoreError>
    where
        F: for<'tx, 'conn> FnMut(
            &'tx mut TenantTx<'conn>,
        ) -> BoxFuture<'tx, Result<T, PgStoreError>>,
    {
        self.execute_fenced_write_inner(ctx, None, visible_direction_ids, read_sensitive, op)
            .await
    }

    async fn execute_fenced_write_inner<T, F>(
        &self,
        ctx: &TenantCtx,
        admission: Option<&PerOrgTokenBucket>,
        visible_direction_ids: &str,
        read_sensitive: bool,
        mut op: F,
    ) -> Result<(T, Option<String>), PgStoreError>
    where
        F: for<'tx, 'conn> FnMut(
            &'tx mut TenantTx<'conn>,
        ) -> BoxFuture<'tx, Result<T, PgStoreError>>,
    {
        let org_id = ctx.org_id.as_str();
        let mut route = self.resolve(org_id).await?;

        for attempt in 0..2u8 {
            let _permit = if route.tier_kind == PodTierKind::SharedPod
                && let Some(bucket) = admission
            {
                Some(
                    bucket
                        .acquire_shared_pod_slot(org_id, HARD_MAX_WAIT_MS_PER_ORG)
                        .await?,
                )
            } else {
                None
            };

            let prologue = TenantPrologueCtx::from_tenant_ctx(
                ctx,
                route.placement_epoch,
                visible_direction_ids,
                read_sensitive,
                false,
            )?;

            let rw_pool = route.rw_pool.clone();
            match begin_write_tx(&rw_pool, &prologue).await {
                Ok(mut tx) => match op(&mut tx).await {
                    Ok(value) => match tx.commit().await {
                        Ok(()) => {
                            let lsn = capture_post_commit_wal_lsn(&rw_pool).await.ok();
                            if let Some(ref w) = lsn {
                                self.record_post_commit_lsn(org_id, w);
                            }
                            return Ok((value, lsn));
                        }
                        Err(PgStoreError::PlacementFenced(msg)) if attempt == 0 => {
                            let _ = msg;
                            route = self.invalidate_and_reload(org_id).await?;
                            continue;
                        }
                        Err(err) => return Err(err),
                    },
                    Err(PgStoreError::PlacementFenced(_)) if attempt == 0 => {
                        let _ = tx.rollback().await;
                        route = self.invalidate_and_reload(org_id).await?;
                        continue;
                    }
                    Err(err) => {
                        let _ = tx.rollback().await;
                        return Err(err);
                    }
                },
                Err(PgStoreError::PlacementFenced(_)) if attempt == 0 => {
                    route = self.invalidate_and_reload(org_id).await?;
                    continue;
                }
                Err(err) => return Err(err),
            }
        }

        Err(PgStoreError::PlacementFenced(format!(
            "org `{org_id}` remained fenced after control-plane reload"
        )))
    }

    /// Executes a consistent read transaction using `WAIT FOR LSN` (`MODE 'standby_replay'`,
    /// `TIMEOUT '500ms'`, `NO_THROW`) on `ro_pool` with transparent fallback to `rw_pool`.
    pub async fn execute_consistent_read<T, F>(
        &self,
        ctx: &TenantCtx,
        visible_direction_ids: &str,
        read_sensitive: bool,
        min_commit_lsn: Option<&str>,
        timeout_ms: u32,
        op: F,
    ) -> Result<(T, ReadRouteTarget), PgStoreError>
    where
        F: for<'tx, 'conn> FnOnce(
            &'tx mut TenantTx<'conn>,
        ) -> BoxFuture<'tx, Result<T, PgStoreError>>,
    {
        let org_id = ctx.org_id.as_str();
        let route = self.resolve(org_id).await?;
        let effective_lsn = min_commit_lsn
            .map(str::to_owned)
            .or_else(|| self.latest_post_commit_lsn(org_id));

        let (mut conn, target) = acquire_consistent_ro_or_primary(
            &route.ro_pool,
            &route.rw_pool,
            effective_lsn.as_deref(),
            timeout_ms,
        )
        .await?;

        let prologue = TenantPrologueCtx::from_tenant_ctx(
            ctx,
            route.placement_epoch,
            visible_direction_ids,
            read_sensitive,
            false,
        )?;
        let mut tx = begin_read_tx_on_conn(&mut conn, &prologue).await?;
        let res = op(&mut tx).await;
        match res {
            Ok(v) => {
                tx.commit().await?;
                Ok((v, target))
            }
            Err(e) => {
                let _ = tx.rollback().await;
                Err(e)
            }
        }
    }
}
