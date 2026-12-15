use super::{
    DataPlanePoolFactory, OrgWatermark, PgConnectOptions, PgPool, PgPoolOptions, PgStoreError,
    PlacementFreezeState, PlacementRouter, PodRoute, PoolFactoryConfig, PoolProfile, TenantPodRepo,
    WorkerPool, lsn_to_u64, normalize_pg19_wal_lsn,
};

impl PlacementRouter {
    /// Pre-registers `(rw_pool, ro_pool)` for `pod_id` (used in tests or pre-warmed pod pools).
    pub fn register_pod_pools(&self, pod_id: impl Into<String>, rw_pool: PgPool, ro_pool: PgPool) {
        if let Ok(mut guard) = self.pod_pools.write() {
            guard.insert(pod_id.into(), (rw_pool, ro_pool));
        }
    }

    /// Registers an isolated [`WorkerPool`] (`aifina_worker`) for `pod_id`.
    pub fn register_pod_worker_pool(&self, pod_id: impl Into<String>, worker_pool: WorkerPool) {
        if let Ok(mut guard) = self.worker_pools.write() {
            guard.insert(pod_id.into(), worker_pool);
        }
    }

    /// Returns the registered isolated [`WorkerPool`] for `pod_id`, if configured.
    #[must_use]
    pub fn worker_pool_for_pod(&self, pod_id: &str) -> Option<WorkerPool> {
        self.worker_pools
            .read()
            .ok()
            .and_then(|g| g.get(pod_id).cloned())
    }

    /// Registers a privileged `aifina_migrator` pool for `pod_id` (used strictly for DR promotion).
    pub fn register_pod_migrator_pool(&self, pod_id: impl Into<String>, migrator_pool: PgPool) {
        if let Ok(mut guard) = self.migrator_pools.write() {
            guard.insert(pod_id.into(), migrator_pool);
        }
    }

    /// Returns the registered privileged `aifina_migrator` pool for `pod_id`, if configured.
    #[must_use]
    pub fn migrator_pool_for_pod(&self, pod_id: &str) -> Option<PgPool> {
        self.migrator_pools
            .read()
            .ok()
            .and_then(|g| g.get(pod_id).cloned())
    }

    /// Returns the registered OLTP read-write `PgPool` for `pod_id`, if configured.
    #[must_use]
    pub fn rw_pool_for_pod(&self, pod_id: &str) -> Option<PgPool> {
        self.pod_pools
            .read()
            .ok()
            .and_then(|g| g.get(pod_id).map(|(rw, _)| rw.clone()))
    }

    /// Returns all registered `(pod_id, rw_pool)` pairs.
    #[must_use]
    pub fn registered_pod_rw_pools(&self) -> Vec<(String, PgPool)> {
        self.pod_pools
            .read()
            .ok()
            .map(|g| {
                g.iter()
                    .map(|(id, (rw, _))| (id.clone(), rw.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn cached_org_ids(&self) -> Vec<String> {
        self.l1_routes
            .read()
            .map(|routes| routes.keys().cloned().collect())
            .unwrap_or_default()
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

    /// Returns the cached L1 `placement_epoch` for `org_id`, if present.
    #[must_use]
    pub fn cached_placement_epoch(&self, org_id: &str) -> Option<i64> {
        self.l1_routes
            .read()
            .ok()
            .and_then(|g| g.get(org_id).map(|r| r.placement_epoch))
    }

    /// Records a normalized post-commit WAL LSN watermark for `org_id` monotonically.
    pub fn record_post_commit_lsn(&self, org_id: &str, lsn: &str) {
        if let Some(norm) = normalize_pg19_wal_lsn(lsn)
            && let Some(new_val) = lsn_to_u64(&norm)
            && let Ok(mut guard) = self.watermarks.write()
        {
            let should_update = match guard.get(org_id) {
                Some(OrgWatermark::Lsn(cur)) => {
                    lsn_to_u64(cur).is_none_or(|cur_val| new_val >= cur_val)
                }
                Some(OrgWatermark::ForcePrimary) | None => true,
            };
            if should_update {
                guard.insert(org_id.to_owned(), OrgWatermark::Lsn(norm));
            }
        }
    }

    /// Invalidates any cached watermark for `org_id` and forces subsequent reads to primary
    /// until a fresh post-commit LSN is captured (prevents stale replica reads after LSN capture errors).
    pub fn mark_watermark_force_primary(&self, org_id: &str) {
        if let Ok(mut guard) = self.watermarks.write() {
            guard.insert(org_id.to_owned(), OrgWatermark::ForcePrimary);
        }
    }

    /// Returns the latest normalized post-commit WAL LSN watermark for `org_id`, if valid.
    #[must_use]
    pub fn latest_post_commit_lsn(&self, org_id: &str) -> Option<String> {
        self.watermarks
            .read()
            .ok()
            .and_then(|g| match g.get(org_id) {
                Some(OrgWatermark::Lsn(lsn)) => Some(lsn.clone()),
                Some(OrgWatermark::ForcePrimary) | None => None,
            })
    }

    pub(super) fn is_watermark_force_primary(&self, org_id: &str) -> bool {
        self.watermarks
            .read()
            .ok()
            .is_some_and(|g| matches!(g.get(org_id), Some(OrgWatermark::ForcePrimary)))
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

        let (rw_pool, ro_pool) = if self.sqlite_pod_for(&rec.pod_id).is_some() {
            let placeholder_opts = PgConnectOptions::new().host("127.0.0.1").port(1);
            let rw = PgPoolOptions::new()
                .max_connections(1)
                .connect_lazy_with(placeholder_opts.clone());
            let ro = PgPoolOptions::new()
                .max_connections(1)
                .connect_lazy_with(placeholder_opts);
            (rw, ro)
        } else {
            self.get_or_connect_pod_pools(
                &rec.pod_id,
                &rec.odyssey_rw_endpoint,
                &rec.odyssey_ro_endpoint,
            )
            .await?
        };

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

    pub(super) async fn get_or_connect_pod_pools(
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
}
