//! `PlacementRouter`: L1 route hint cache (`placement_epoch`), fenced write execution
//! (`SQLSTATE 55000 AXIOMA_PLACEMENT_FENCED` rollback + invalidate + reload + retry admission
//! enforcement), post-commit WAL LSN watermark tracking (fail-closed on LSN capture errors),
//! PG 19 `WAIT FOR LSN` (`MODE 'standby_replay'`) with transparent primary fallback, isolated
//! [`WorkerPool`] registry, and atomic PG `cmd_receipt` + `sys_outbox` TX1/TX2 helpers.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use aifina_core::TenantCtx;
use aifina_ports::{BoxFuture, OutboxEvent};
use ed25519_dalek::VerifyingKey;
use sqlx::pool::PoolConnection;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool, Postgres};
use zeroize::Zeroizing;

use crate::authority::{ExternalAuthorityAnchor, ExternalEffectGatewayPort};
use crate::sqlite_pod_ops::{
    claim_sqlite_cmd_receipt_tx1, complete_sqlite_atomic_write_tx2, probe_sqlite_cmd_receipt,
    release_sqlite_cmd_receipt_lease,
};
use crate::sync::SyncChangelogDraft;

use crate::control_plane::{CpPartnerClientGrantRow, CpPartnerEpochs, PodTierKind, TenantPodRepo};
use crate::outbox::{
    ClaimReceiptPg19Outcome, IdempotentClaimOutcome, begin_commit_cmd_receipt_pg19,
    claim_idempotency_lease_pg19, complete_cmd_receipt_cas_pg19, enqueue_outbox_event_on_conn,
    mark_cmd_receipt_ambiguous_pg19, probe_cmd_receipt_pg19, record_cmd_receipt_wal_lsn_pg19,
    release_cmd_receipt_lease_pg19,
};
use crate::pool_factory::{
    DataPlanePoolFactory, PgStoreError, PoolFactoryConfig, PoolProfile, WorkerPool,
};
use crate::tenant_tx::{
    TenantPrologueCtx, TenantTx, begin_read_tx, begin_read_tx_on_conn, begin_write_tx,
    capture_post_commit_wal_lsn,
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum OrgWatermark {
    /// Monotonically advancing normalized post-commit WAL LSN.
    Lsn(String),
    /// A post-commit LSN capture failed after commit; MUST route reads directly to primary
    /// until a subsequent commit captures a fresh LSN (0 stale replica reads possible).
    ForcePrimary,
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

fn lsn_to_u64(lsn: &str) -> Option<u64> {
    let (hi, lo) = parse_valid_pg_lsn(lsn)?;
    Some((u64::from(hi) << 32) | u64::from(lo))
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
        // Use Simple Query Protocol (`raw_sql`) so one-off LSN literals never pollute Odyssey's
        // prepared-statement cache.
        use sqlx::Row as _;
        let wait_sql = format!(
            "WAIT FOR LSN '{lsn}' WITH (MODE 'standby_replay', TIMEOUT '{timeout_ms}ms', NO_THROW);"
        );
        let status = sqlx::raw_sql(AssertSqlSafe(wait_sql))
            .fetch_one(&mut *ro_conn)
            .await
            .ok()
            .and_then(|row| row.try_get::<String, _>(0).ok());
        if status.as_deref() == Some("success") {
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

/// Runtime authority & DR promotion dependencies attached to [`PlacementRouter`] so
/// `CommandBus` (`PgCommandBus`) executes `authority.claim_dr_writer` fail-closed.
#[derive(Clone)]
pub struct AuthorityDrContext {
    /// External authority anchor (Control Plane ledger or On-Prem `seal.jcs` + vault).
    pub anchor: Arc<dyn ExternalAuthorityAnchor>,
    /// External effect gateway used for read-only receipt reconciliation during DR.
    pub gateway: Arc<dyn ExternalEffectGatewayPort>,
    /// Owner Ed25519 recovery public key verifying recovery claim & clearance signatures.
    pub owner_recovery_pubkey: VerifyingKey,
    /// Privileged `aifina_migrator` pool authorized to call `axioma.promote_runtime_lineage_dr`.
    pub authority_pool: Option<PgPool>,
}

/// Optional predicate validating whether `(org_id, pod_id, placement_epoch)` has passed
/// external-anchor boot admission verification before retrying a fenced write on a newly
/// resolved pod.
pub type BootVerifiedPredicate = Arc<dyn Fn(&str, &str, i64) -> bool + Send + Sync>;

type SqlitePodTarget = (PathBuf, Option<Zeroizing<[u8; 32]>>);

/// Placement router maintaining an L1 `OrgId -> PodRoute` hint cache, isolated [`WorkerPool`]s,
/// privileged `aifina_migrator` pools, post-commit WAL LSN watermarks, and automatic Control Plane
/// reload on `55000 AXIOMA_PLACEMENT_FENCED`.
pub struct PlacementRouter {
    cp_pool: Option<PgPool>,
    l1_routes: RwLock<HashMap<String, PodRoute>>,
    pod_pools: RwLock<HashMap<String, (PgPool, PgPool)>>,
    sqlite_pods: RwLock<HashMap<String, SqlitePodTarget>>,
    sqlite_fenced_write_rejections: AtomicU64,
    worker_pools: RwLock<HashMap<String, WorkerPool>>,
    migrator_pools: RwLock<HashMap<String, PgPool>>,
    watermarks: RwLock<HashMap<String, OrgWatermark>>,
    authority_dr: Mutex<Option<AuthorityDrContext>>,
    boot_verified_predicate: RwLock<Option<BootVerifiedPredicate>>,
}

impl PlacementRouter {
    /// Creates a `PlacementRouter` backed by a Control Plane `PgPool`.
    #[must_use]
    pub fn with_control_plane(cp_pool: PgPool) -> Self {
        Self {
            cp_pool: Some(cp_pool),
            l1_routes: RwLock::new(HashMap::new()),
            pod_pools: RwLock::new(HashMap::new()),
            sqlite_pods: RwLock::new(HashMap::new()),
            sqlite_fenced_write_rejections: AtomicU64::new(0),
            worker_pools: RwLock::new(HashMap::new()),
            migrator_pools: RwLock::new(HashMap::new()),
            watermarks: RwLock::new(HashMap::new()),
            authority_dr: Mutex::new(None),
            boot_verified_predicate: RwLock::new(None),
        }
    }

    /// Creates a `PlacementRouter` with pre-registered routes/pools (for E2E tests or static single-pod wiring).
    #[must_use]
    pub fn new_empty() -> Self {
        Self {
            cp_pool: None,
            l1_routes: RwLock::new(HashMap::new()),
            pod_pools: RwLock::new(HashMap::new()),
            sqlite_pods: RwLock::new(HashMap::new()),
            sqlite_fenced_write_rejections: AtomicU64::new(0),
            worker_pools: RwLock::new(HashMap::new()),
            migrator_pools: RwLock::new(HashMap::new()),
            watermarks: RwLock::new(HashMap::new()),
            authority_dr: Mutex::new(None),
            boot_verified_predicate: RwLock::new(None),
        }
    }

    /// Registers a standalone/on-prem encrypted SQLite pod so live HTTP reads and fenced writes
    /// execute directly against that SQLite database before/during `STANDALONE_TO_CLOUD` cutover.
    pub fn register_sqlite_pod(
        &self,
        pod_id: &str,
        db_path: PathBuf,
        dek: Option<Zeroizing<[u8; 32]>>,
    ) {
        if let Ok(mut g) = self.sqlite_pods.write() {
            g.insert(pod_id.to_owned(), (db_path, dek));
        }
    }

    /// Returns the registered SQLite `(db_path, dek)` backend for `pod_id`, if any.
    #[must_use]
    pub fn sqlite_pod_for(&self, pod_id: &str) -> Option<(PathBuf, Option<Zeroizing<[u8; 32]>>)> {
        self.sqlite_pods.read().ok().and_then(|g| {
            g.get(pod_id)
                .map(|(p, k)| (p.clone(), k.as_ref().map(|d| Zeroizing::new(**d))))
        })
    }

    /// Returns the count of writes rejected directly by a standalone SQLite pod's fence trigger.
    #[must_use]
    pub fn sqlite_fenced_write_rejections(&self) -> u64 {
        self.sqlite_fenced_write_rejections.load(Ordering::Relaxed)
    }

    /// Installs a predicate checked whenever a fenced write reloads a new `(org_id, pod_id, placement_epoch)`
    /// route so writes NEVER execute on an unchecked destination pod without external-anchor verification.
    pub fn set_boot_verified_predicate(&self, predicate: BootVerifiedPredicate) {
        if let Ok(mut g) = self.boot_verified_predicate.write() {
            *g = Some(predicate);
        }
    }

    fn is_route_boot_verified(&self, org_id: &str, pod_id: &str, placement_epoch: i64) -> bool {
        let Ok(g) = self.boot_verified_predicate.read() else {
            return false;
        };
        match g.as_ref() {
            Some(pred) => pred(org_id, pod_id, placement_epoch),
            None => true,
        }
    }

    /// Configures authority anchor, gateway, owner recovery key, and privileged DR pool for `CommandBus`.
    pub fn configure_authority_dr(&self, ctx: AuthorityDrContext) {
        if let Ok(mut g) = self.authority_dr.lock() {
            *g = Some(ctx);
        }
    }

    /// Returns the configured [`AuthorityDrContext`], if any.
    #[must_use]
    pub fn authority_dr_context(&self) -> Option<AuthorityDrContext> {
        self.authority_dr.lock().ok().and_then(|g| g.clone())
    }

    /// Lists `(org_id, placement_epoch)` for organizations placed on `pod_id` (or all pods when `pod_id` is `None`).
    pub async fn list_placed_orgs(
        &self,
        pod_id: Option<&str>,
    ) -> Result<Vec<(String, String, i64)>, PgStoreError> {
        let Some(cp) = &self.cp_pool else {
            return Err(PgStoreError::AuthorityFenced(
                "Control Plane pool unavailable while enumerating placed organizations".to_owned(),
            ));
        };
        let rows: Vec<(String, String, i64)> = if let Some(pid) = pod_id {
            sqlx::query_as(
                "SELECT tenant_account_id, org_id, placement_epoch
                 FROM aifina_cp.cp_tenant_placement
                 WHERE pod_id = $1
                 ORDER BY org_id ASC",
            )
            .bind(pid)
            .fetch_all(cp)
            .await
        } else {
            sqlx::query_as(
                "SELECT tenant_account_id, org_id, placement_epoch
                 FROM aifina_cp.cp_tenant_placement
                 ORDER BY org_id ASC",
            )
            .fetch_all(cp)
            .await
        }
        .map_err(|e| PgStoreError::Backend(format!("list_placed_orgs failed: {e}")))?;
        Ok(rows)
    }

    /// Looks up the authoritative `tenant_account_id` for `org_id` from `aifina_cp.cp_tenant_placement`.
    pub async fn lookup_tenant_id_for_org(
        &self,
        org_id: &str,
    ) -> Result<Option<String>, PgStoreError> {
        let Some(cp) = &self.cp_pool else {
            return Ok(None);
        };
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT tenant_account_id FROM aifina_cp.cp_tenant_placement WHERE org_id = $1",
        )
        .bind(org_id)
        .fetch_optional(cp)
        .await
        .map_err(|e| PgStoreError::Backend(format!("lookup_tenant_id_for_org failed: {e}")))?;
        Ok(row.map(|(t,)| t))
    }

    /// Returns the attached Control Plane `PgPool`, if configured.
    #[must_use]
    pub const fn cp_pool(&self) -> Option<&PgPool> {
        self.cp_pool.as_ref()
    }

    /// Reads the live `ACTIVE` `aifina_cp.cp_partner_client_grant` row from Control Plane DB.
    pub async fn lookup_active_partner_client_grant(
        &self,
        partner_firm_id: &str,
        org_id: &str,
    ) -> Result<Option<CpPartnerClientGrantRow>, PgStoreError> {
        let Some(cp) = &self.cp_pool else {
            return Ok(None);
        };
        TenantPodRepo::get_active_partner_client_grant(cp, partner_firm_id, org_id).await
    }

    /// Returns `true` iff Control Plane DB has an `ACTIVE` `cp_partner_client_grant` for `org_id`.
    pub async fn has_active_partner_grant_for_org(
        &self,
        org_id: &str,
    ) -> Result<bool, PgStoreError> {
        let Some(cp) = &self.cp_pool else {
            return Ok(false);
        };
        TenantPodRepo::has_active_partner_grant_for_org(cp, org_id).await
    }

    /// Validates a partner session's `(staff_epoch, assignment_epoch, engagement_epoch)` and active
    /// pool/lane assignment against live authoritative Control Plane tables (`M11` instant `< 1s` revocation).
    #[allow(clippy::too_many_arguments)]
    pub async fn validate_partner_session_epochs(
        &self,
        partner_firm_id: &str,
        staff_identity_id: &str,
        org_id: &str,
        session_staff_epoch: i64,
        session_assignment_epoch: i64,
        session_engagement_epoch: i64,
        expected_lane_role: Option<&str>,
    ) -> Result<CpPartnerEpochs, PgStoreError> {
        let Some(cp) = &self.cp_pool else {
            return Err(PgStoreError::PartnerSessionRevoked(
                "Control Plane pool unavailable for partner epoch validation".to_owned(),
            ));
        };
        let Some(live) = TenantPodRepo::get_partner_session_epochs(
            cp,
            partner_firm_id,
            staff_identity_id,
            org_id,
        )
        .await?
        else {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "no active partner firm/staff/grant binding for ({partner_firm_id}, {staff_identity_id}, {org_id})"
            )));
        };
        if live.firm_status != "ACTIVE"
            || live.staff_status != "ACTIVE"
            || live.grant_status != "ACTIVE"
        {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "partner binding revoked (firm={}, staff={}, grant={})",
                live.firm_status, live.staff_status, live.grant_status
            )));
        }
        if !live.pool_assignment_active {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "no active pool assignment for ({partner_firm_id}, {staff_identity_id}, {org_id})"
            )));
        }
        if let Some(expected_lane) = expected_lane_role
            && live.active_lane_role.as_deref() != Some(expected_lane)
        {
            return Err(PgStoreError::InvalidPrologue(format!(
                "active pool lane {:?} does not match expected `{expected_lane}`",
                live.active_lane_role
            )));
        }
        if session_staff_epoch != live.staff_epoch {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "stale staff_epoch {session_staff_epoch} != authoritative {}",
                live.staff_epoch
            )));
        }
        if session_assignment_epoch != live.assignment_epoch {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "stale assignment_epoch {session_assignment_epoch} != authoritative {}",
                live.assignment_epoch
            )));
        }
        if session_engagement_epoch != live.engagement_epoch {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "stale engagement_epoch {session_engagement_epoch} != authoritative {}",
                live.engagement_epoch
            )));
        }
        if let Some(pool_assign_ep) = live.pool_assignment_epoch
            && session_assignment_epoch != pool_assign_ep
        {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "stale pool assignment_epoch {session_assignment_epoch} != {pool_assign_ep}"
            )));
        }
        if let Some(pool_eng_ep) = live.pool_engagement_epoch
            && session_engagement_epoch != pool_eng_ep
        {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "stale pool engagement_epoch {session_engagement_epoch} != {pool_eng_ep}"
            )));
        }
        Ok(live)
    }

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

    fn is_watermark_force_primary(&self, org_id: &str) -> bool {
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
    /// 2. Acquires `PerOrgTokenBucket` permit on `SHARED_POD` (including on retry when a stale
    ///    `DEDICATED_DB` route reloads onto a `SHARED_POD`!).
    /// 3. Runs `TenantTx` (1-RTT 8-GUC + `assert_write_admission` with `FOR SHARE` + shared org lock).
    /// 4. On `55000 AXIOMA_PLACEMENT_FENCED`, rolls back, invalidates L1, reloads from CP, and
    ///    retries once if reloaded route is `ACTIVE` (or fails closed with 0 writes).
    /// 5. Captures post-commit normalized WAL watermark via `axioma.wal_insert_end_lsn()` strictly
    ///    AFTER commit. If LSN capture fails, invalidates the org watermark to force primary reads
    ///    and propagates `Err` (never swallows errors or returns a stale LSN!).
    pub async fn execute_fenced_write<T, F>(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        visible_direction_ids: &str,
        read_sensitive: bool,
        op: F,
    ) -> Result<(T, String), PgStoreError>
    where
        F: for<'tx, 'conn> FnMut(
            &'tx mut TenantTx<'conn>,
        ) -> BoxFuture<'tx, Result<T, PgStoreError>>,
    {
        self.execute_fenced_write_with_admission(
            ctx,
            admission,
            false,
            visible_direction_ids,
            read_sensitive,
            op,
        )
        .await
    }

    /// Executes a fenced [`TenantTx`] write where the caller may ALREADY hold a Shared-Pod
    /// [`PerOrgTokenBucket`] permit (`already_holds_shared_permit = true`), while still
    /// guaranteeing that if a request initially admitted on a `DEDICATED_DB` (`false`) retries
    /// onto a `SHARED_POD`, a permit is acquired from `admission` before touching PG.
    pub async fn execute_fenced_write_with_admission<T, F>(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        visible_direction_ids: &str,
        read_sensitive: bool,
        mut op: F,
    ) -> Result<(T, String), PgStoreError>
    where
        F: for<'tx, 'conn> FnMut(
            &'tx mut TenantTx<'conn>,
        ) -> BoxFuture<'tx, Result<T, PgStoreError>>,
    {
        let org_id = ctx.org_id.as_str();
        let mut route = self.resolve(org_id).await?;

        for attempt in 0..2u8 {
            let _permit =
                if route.tier_kind == PodTierKind::SharedPod && !already_holds_shared_permit {
                    Some(
                        admission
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
                crate::cqrs_adapters::current_pg_sandbox_mode(),
            )?;

            let rw_pool = route.rw_pool.clone();
            match begin_write_tx(&rw_pool, &prologue).await {
                Ok(mut tx) => match op(&mut tx).await {
                    Ok(value) => {
                        let pre_commit_locks = if let Some(guard) =
                            crate::cqrs_adapters::current_pg_pre_commit_guard()
                        {
                            match guard().await {
                                Ok(locks) => locks,
                                Err(err) => {
                                    let _ = tx.rollback().await;
                                    return Err(err);
                                }
                            }
                        } else {
                            Vec::new()
                        };
                        let commit_res = tx.commit().await;
                        for lock_tx in pre_commit_locks {
                            let _ = lock_tx.commit().await;
                        }
                        match commit_res {
                            Ok(()) => match capture_post_commit_wal_lsn(&rw_pool).await {
                                Ok(lsn) => {
                                    let norm = normalize_pg19_wal_lsn(&lsn).unwrap_or(lsn);
                                    self.record_post_commit_lsn(org_id, &norm);
                                    return Ok((value, norm));
                                }
                                Err(err) => {
                                    self.mark_watermark_force_primary(org_id);
                                    return Err(PgStoreError::Backend(format!(
                                        "post-commit WAL LSN capture failed for org `{org_id}` (reads forced to primary): {err}"
                                    )));
                                }
                            },
                            Err(PgStoreError::PlacementFenced(_)) if attempt == 0 => {
                                route = self.invalidate_and_reload(org_id).await?;
                                if !self.is_route_boot_verified(
                                    org_id,
                                    &route.pod_id,
                                    route.placement_epoch,
                                ) {
                                    return Err(PgStoreError::PlacementFenced(format!(
                                        "reloaded route ({org_id}, {}, epoch={}) requires fresh external-anchor verification",
                                        route.pod_id, route.placement_epoch
                                    )));
                                }
                                continue;
                            }
                            Err(err) => return Err(err),
                        }
                    }
                    Err(PgStoreError::PlacementFenced(_)) if attempt == 0 => {
                        let _ = tx.rollback().await;
                        route = self.invalidate_and_reload(org_id).await?;
                        if !self.is_route_boot_verified(
                            org_id,
                            &route.pod_id,
                            route.placement_epoch,
                        ) {
                            return Err(PgStoreError::PlacementFenced(format!(
                                "reloaded route ({org_id}, {}, epoch={}) requires fresh external-anchor verification",
                                route.pod_id, route.placement_epoch
                            )));
                        }
                        continue;
                    }
                    Err(err) => {
                        let _ = tx.rollback().await;
                        return Err(err);
                    }
                },
                Err(PgStoreError::PlacementFenced(_)) if attempt == 0 => {
                    route = self.invalidate_and_reload(org_id).await?;
                    if !self.is_route_boot_verified(org_id, &route.pod_id, route.placement_epoch) {
                        return Err(PgStoreError::PlacementFenced(format!(
                            "reloaded route ({org_id}, {}, epoch={}) requires fresh external-anchor verification",
                            route.pod_id, route.placement_epoch
                        )));
                    }
                    continue;
                }
                Err(err) => return Err(err),
            }
        }

        Err(PgStoreError::PlacementFenced(format!(
            "org `{org_id}` remained fenced after control-plane reload"
        )))
    }

    /// Best-effort persistence of a verified post-commit WAL LSN onto an already-`COMPLETED`
    /// `cmd_receipt` row so future peer replays can return the exact watermark in 1 read.
    pub async fn persist_cmd_receipt_wal_lsn_best_effort(
        &self,
        ctx: &TenantCtx,
        idempotency_key: &str,
        wal_lsn: &str,
    ) {
        let Some(norm) = normalize_pg19_wal_lsn(wal_lsn) else {
            return;
        };
        let org_id = ctx.org_id.as_str();
        let Ok(route) = self.resolve(org_id).await else {
            return;
        };
        if self.sqlite_pod_for(&route.pod_id).is_some() {
            return;
        }
        let Ok(prologue) = TenantPrologueCtx::from_verified_tenant_ctx(
            ctx,
            route.placement_epoch,
            crate::cqrs_adapters::current_pg_sandbox_mode(),
        ) else {
            return;
        };
        if let Ok(mut tx) = begin_write_tx(&route.rw_pool, &prologue).await {
            if record_cmd_receipt_wal_lsn_pg19(tx.conn(), org_id, idempotency_key, &norm)
                .await
                .is_ok()
            {
                let _ = tx.commit().await;
            } else {
                let _ = tx.rollback().await;
            }
        }
    }

    /// Barrier 6 read-only PG `cmd_receipt` probe on the primary RW pool (zero stale misses).
    ///
    /// For any `COMPLETED` receipt, guarantees a usable normalized `commit_wal_lsn >= L_commit`
    /// and advances this router's watermark monotonically (capturing a fresh primary LSN if the
    /// original writer failed post-commit LSN capture, or failing closed + forcing primary reads
    /// if LSN capture is currently unavailable).
    pub async fn probe_idempotency_receipt(
        &self,
        ctx: &TenantCtx,
        idempotency_key: &str,
        payload_sha256: &str,
    ) -> Result<Option<ClaimReceiptPg19Outcome>, PgStoreError> {
        let org_id = ctx.org_id.as_str();
        let route = self.resolve(org_id).await?;
        if let Some((db_path, dek)) = self.sqlite_pod_for(&route.pod_id) {
            return probe_sqlite_cmd_receipt(
                db_path,
                dek,
                org_id.to_owned(),
                idempotency_key.to_owned(),
                payload_sha256.to_owned(),
            )
            .await;
        }
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(
            ctx,
            route.placement_epoch,
            crate::cqrs_adapters::current_pg_sandbox_mode(),
        )?;
        let mut tx = begin_read_tx(&route.rw_pool, &prologue).await?;
        let res = probe_cmd_receipt_pg19(tx.conn(), org_id, idempotency_key, payload_sha256).await;
        let outcome = match res {
            Ok(outcome) => {
                tx.commit().await?;
                outcome
            }
            Err(err) => {
                let _ = tx.rollback().await;
                return Err(err);
            }
        };

        let Some(mut rec) = outcome else {
            return Ok(None);
        };

        if rec.status == "COMPLETED" {
            if let Some(norm) = rec
                .commit_wal_lsn
                .as_deref()
                .and_then(normalize_pg19_wal_lsn)
            {
                self.record_post_commit_lsn(org_id, &norm);
                rec.commit_wal_lsn = Some(norm);
            } else {
                // Receipt committed on primary BEFORE this read snapshot; any primary WAL LSN
                // captured right now is mathematically guaranteed >= L_commit.
                match capture_post_commit_wal_lsn(&route.rw_pool).await {
                    Ok(lsn) => {
                        let norm = normalize_pg19_wal_lsn(&lsn).unwrap_or(lsn);
                        self.record_post_commit_lsn(org_id, &norm);
                        rec.commit_wal_lsn = Some(norm);
                    }
                    Err(err) => {
                        self.mark_watermark_force_primary(org_id);
                        return Err(PgStoreError::Backend(format!(
                            "replay post-commit WAL LSN capture failed for org `{org_id}` (reads forced to primary): {err}"
                        )));
                    }
                }
            }
        }

        Ok(Some(rec))
    }

    /// Barrier 8 TX1 PG 19 T14 `cmd_receipt` claim / expired-lease takeover.
    #[allow(clippy::too_many_arguments)]
    pub async fn claim_idempotency_lease_tx1(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        command_type: &str,
        idempotency_key: &str,
        payload_sha256: &str,
        now_epoch_secs: i64,
        lease_ttl_secs: i64,
    ) -> Result<IdempotentClaimOutcome, PgStoreError> {
        let org_id = ctx.org_id.as_str().to_owned();
        let route = self.resolve(&org_id).await?;
        if let Some((db_path, dek)) = self.sqlite_pod_for(&route.pod_id) {
            match claim_sqlite_cmd_receipt_tx1(
                db_path,
                dek.as_ref(),
                org_id.clone(),
                command_type.to_owned(),
                idempotency_key.to_owned(),
                payload_sha256.to_owned(),
                now_epoch_secs,
                lease_ttl_secs,
            )
            .await
            {
                Ok(outcome) => return Ok(outcome),
                Err(PgStoreError::PlacementFenced(reason)) => {
                    self.sqlite_fenced_write_rejections
                        .fetch_add(1, Ordering::Relaxed);
                    let reloaded = self.invalidate_and_reload(&org_id).await?;
                    if self.sqlite_pod_for(&reloaded.pod_id).is_some()
                        || !self.is_route_boot_verified(
                            &org_id,
                            &reloaded.pod_id,
                            reloaded.placement_epoch,
                        )
                    {
                        return Err(PgStoreError::PlacementFenced(reason));
                    }
                    // CP already moved org to a verified PG target pod; fall through to PG TX1.
                }
                Err(err) => return Err(err),
            }
        }
        let cmd_t = command_type.to_owned();
        let key = idempotency_key.to_owned();
        let hash = payload_sha256.to_owned();
        let (mut outcome, post_lsn) = self
            .execute_fenced_write_with_admission(
                ctx,
                admission,
                already_holds_shared_permit,
                ctx.visible_direction_ids.as_str(),
                ctx.read_sensitive,
                move |tx| {
                    let org = org_id.clone();
                    let ct = cmd_t.clone();
                    let k = key.clone();
                    let h = hash.clone();
                    Box::pin(async move {
                        claim_idempotency_lease_pg19(
                            tx.conn(),
                            &org,
                            &ct,
                            &k,
                            &h,
                            now_epoch_secs,
                            lease_ttl_secs,
                        )
                        .await
                    })
                },
            )
            .await?;

        if let IdempotentClaimOutcome::AlreadyCompleted {
            ref mut commit_wal_lsn,
            ..
        } = outcome
        {
            let resolved = commit_wal_lsn
                .as_deref()
                .and_then(normalize_pg19_wal_lsn)
                .unwrap_or(post_lsn);
            self.record_post_commit_lsn(ctx.org_id.as_str(), &resolved);
            *commit_wal_lsn = Some(resolved);
        }
        Ok(outcome)
    }

    /// Releases an `IN_PROGRESS` TX1 lease on pre-dispatch failure in PostgreSQL `cmd_receipt`.
    pub async fn release_idempotency_lease_tx1(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        idempotency_key: &str,
        lease_token: &str,
    ) -> Result<bool, PgStoreError> {
        let org_id = ctx.org_id.as_str();
        let route = self.resolve(org_id).await?;
        if let Some((db_path, dek)) = self.sqlite_pod_for(&route.pod_id) {
            return release_sqlite_cmd_receipt_lease(
                db_path,
                dek.as_ref(),
                org_id.to_owned(),
                idempotency_key.to_owned(),
                lease_token.to_owned(),
            )
            .await;
        }
        let _permit = if route.tier_kind == PodTierKind::SharedPod && !already_holds_shared_permit {
            Some(
                admission
                    .acquire_shared_pod_slot(org_id, HARD_MAX_WAIT_MS_PER_ORG)
                    .await?,
            )
        } else {
            None
        };
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(
            ctx,
            route.placement_epoch,
            crate::cqrs_adapters::current_pg_sandbox_mode(),
        )?;
        let mut tx = begin_write_tx(&route.rw_pool, &prologue).await?;
        match release_cmd_receipt_lease_pg19(tx.conn(), org_id, idempotency_key, lease_token).await
        {
            Ok(released) => {
                tx.commit().await?;
                Ok(released)
            }
            Err(err) => {
                let _ = tx.rollback().await;
                Err(err)
            }
        }
    }

    /// Acquires exclusive `COMMITTING` status in PostgreSQL `cmd_receipt` before external
    /// side-effecting custody writes (streaming artifacts).
    pub async fn begin_commit_idempotency_tx2(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        idempotency_key: &str,
        lease_token: &str,
    ) -> Result<String, PgStoreError> {
        let org_id = ctx.org_id.as_str().to_owned();
        let key = idempotency_key.to_owned();
        let tok = lease_token.to_owned();
        let (id, _lsn) = self
            .execute_fenced_write_with_admission(
                ctx,
                admission,
                already_holds_shared_permit,
                ctx.visible_direction_ids.as_str(),
                ctx.read_sensitive,
                move |tx| {
                    let org = org_id.clone();
                    let k = key.clone();
                    let t = tok.clone();
                    Box::pin(
                        async move { begin_commit_cmd_receipt_pg19(tx.conn(), &org, &k, &t).await },
                    )
                },
            )
            .await?;
        Ok(id)
    }

    /// Completes `cmd_receipt` CAS (`COMPLETED`) in PostgreSQL (for streaming artifact descriptors).
    #[allow(clippy::too_many_arguments)]
    pub async fn complete_idempotency_tx2_cas(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        idempotency_key: &str,
        lease_token: &str,
        status_code: i32,
        result_jcs: &str,
    ) -> Result<(String, String), PgStoreError> {
        let org_id = ctx.org_id.as_str().to_owned();
        let key = idempotency_key.to_owned();
        let tok = lease_token.to_owned();
        let res = result_jcs.to_owned();
        let (receipt_id, post_lsn) = self
            .execute_fenced_write_with_admission(
                ctx,
                admission,
                already_holds_shared_permit,
                ctx.visible_direction_ids.as_str(),
                ctx.read_sensitive,
                move |tx| {
                    let org = org_id.clone();
                    let k = key.clone();
                    let t = tok.clone();
                    let r = res.clone();
                    Box::pin(async move {
                        complete_cmd_receipt_cas_pg19(tx.conn(), &org, &k, &t, status_code, &r)
                            .await
                    })
                },
            )
            .await?;
        self.persist_cmd_receipt_wal_lsn_best_effort(ctx, idempotency_key, &post_lsn)
            .await;
        Ok((receipt_id, post_lsn))
    }

    /// Marks an `IN_PROGRESS`/`COMMITTING` PG `cmd_receipt` as non-stealable `AMBIGUOUS`.
    pub async fn mark_idempotency_ambiguous(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        idempotency_key: &str,
        lease_token: &str,
    ) -> Result<bool, PgStoreError> {
        let org_id = ctx.org_id.as_str().to_owned();
        let key = idempotency_key.to_owned();
        let tok = lease_token.to_owned();
        let (marked, _lsn) = self
            .execute_fenced_write_with_admission(
                ctx,
                admission,
                already_holds_shared_permit,
                ctx.visible_direction_ids.as_str(),
                ctx.read_sensitive,
                move |tx| {
                    let org = org_id.clone();
                    let k = key.clone();
                    let t = tok.clone();
                    Box::pin(async move {
                        mark_cmd_receipt_ambiguous_pg19(tx.conn(), &org, &k, &t).await
                    })
                },
            )
            .await?;
        Ok(marked)
    }

    /// Executes Barrier 9 **atomic TX2 co-commit** in a SINGLE PostgreSQL transaction:
    /// 1. Acquires fenced `TenantTx` (8-GUC from verified `TenantCtx`, `FOR SHARE` on
    ///    `core_organization`, shared org advisory lock, `assert_write_admission`).
    /// 2. Runs optional pre-commit `tx_hook` inside the open PG transaction.
    /// 3. Inserts `sys_outbox` event (`enqueue_outbox_event_on_conn`).
    /// 4. Completes `cmd_receipt` via `lease_token` CAS (`complete_cmd_receipt_cas_pg19`).
    ///    If `lease_token` was stolen (`rowcount == 0`), rolls back the entire transaction so
    ///    ZERO outbox events are committed!
    /// 5. Commits atomically and captures post-commit WAL LSN strictly after `COMMIT`.
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_atomic_idempotent_write<F>(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        idempotency_key: &str,
        lease_token: &str,
        status_code: i32,
        result_jcs: &str,
        outbox_event: OutboxEvent,
        tx_hook: F,
    ) -> Result<(String, String), PgStoreError>
    where
        F: for<'tx, 'conn> Fn(&'tx mut TenantTx<'conn>) -> BoxFuture<'tx, Result<(), PgStoreError>>
            + Send
            + Sync
            + 'static,
    {
        self.execute_atomic_idempotent_write_with_result(
            ctx,
            admission,
            already_holds_shared_permit,
            idempotency_key,
            lease_token,
            status_code,
            result_jcs,
            outbox_event,
            move |tx| {
                let fut = tx_hook(tx);
                Box::pin(async move {
                    fut.await?;
                    Ok(None)
                })
            },
        )
        .await
        .map(|(id, lsn, _)| (id, lsn))
    }

    /// Finalize the HTTP receipt with a result produced inside its business transaction.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_atomic_idempotent_write_with_result<F>(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        idempotency_key: &str,
        lease_token: &str,
        status_code: i32,
        result_jcs: &str,
        outbox_event: OutboxEvent,
        tx_hook: F,
    ) -> Result<(String, String, String), PgStoreError>
    where
        F: for<'tx, 'conn> Fn(
                &'tx mut TenantTx<'conn>,
            ) -> BoxFuture<'tx, Result<Option<String>, PgStoreError>>
            + Send
            + Sync
            + 'static,
    {
        let org_id = ctx.org_id.as_str().to_owned();
        let route = self.resolve(&org_id).await?;
        if let Some((db_path, dek)) = self.sqlite_pod_for(&route.pod_id) {
            if crate::adapters::metadata::command_ability(
                &outbox_event.topic,
                crate::current_pg_sandbox_mode(),
            )
            .is_some()
            {
                return Err(PgStoreError::PlacementFenced(
                    "Metadata HTTP writes require the admitted PostgreSQL transaction or the local authority host".into(),
                ));
            }
            match complete_sqlite_atomic_write_tx2(
                db_path,
                dek.as_ref(),
                org_id.clone(),
                idempotency_key.to_owned(),
                lease_token.to_owned(),
                status_code,
                result_jcs.to_owned(),
                outbox_event.clone(),
            )
            .await
            {
                Ok(receipt_id) => return Ok((receipt_id, "0/0".to_owned(), result_jcs.to_owned())),
                Err(PgStoreError::PlacementFenced(reason)) => {
                    self.sqlite_fenced_write_rejections
                        .fetch_add(1, Ordering::Relaxed);
                    let reloaded = self.invalidate_and_reload(&org_id).await?;
                    if self.sqlite_pod_for(&reloaded.pod_id).is_some()
                        || !self.is_route_boot_verified(
                            &org_id,
                            &reloaded.pod_id,
                            reloaded.placement_epoch,
                        )
                    {
                        return Err(PgStoreError::PlacementFenced(reason));
                    }
                    // CP already moved org to a verified PG target pod; fall through to PG TX2.
                }
                Err(err) => return Err(err),
            }
        }
        let key = idempotency_key.to_owned();
        let tok = lease_token.to_owned();
        let res_jcs = result_jcs.to_owned();
        let hook_arc = std::sync::Arc::new(tx_hook);

        let ((receipt_id, response), post_lsn) = self
            .execute_fenced_write_with_admission(
                ctx,
                admission,
                already_holds_shared_permit,
                ctx.visible_direction_ids.as_str(),
                ctx.read_sensitive,
                move |tx| {
                    let org = org_id.clone();
                    let k = key.clone();
                    let t = tok.clone();
                    let r = res_jcs.clone();
                    let ev = outbox_event.clone();
                    let hook = std::sync::Arc::clone(&hook_arc);
                    Box::pin(async move {
                        let r = hook(tx).await?.unwrap_or(r);
                        let (status_code, r) =
                            crate::adapters::tax::response(&ev.topic, status_code, r)?;
                        enqueue_outbox_event_on_conn(tx.conn(), &ev).await?;
                        let receipt_id =
                            complete_cmd_receipt_cas_pg19(tx.conn(), &org, &k, &t, status_code, &r)
                                .await?;
                        tx.stage_sync_change(
                            SyncChangelogDraft {
                                entity_table: "cmd_receipt".to_owned(),
                                id: receipt_id.clone(),
                                op_kind: "UPSERT".to_owned(),
                                row_version: 1,
                                payload_jcs: ev.payload_jcs.clone(),
                            },
                            ev.occurred_at_utc_ms,
                        );
                        Ok((receipt_id, r))
                    })
                },
            )
            .await?;
        self.persist_cmd_receipt_wal_lsn_best_effort(ctx, idempotency_key, &post_lsn)
            .await;
        Ok((receipt_id, post_lsn, response))
    }

    /// Executes a consistent read transaction using `WAIT FOR LSN` (`MODE 'standby_replay'`,
    /// `TIMEOUT '500ms'`, `NO_THROW`) on `ro_pool` with transparent fallback to `rw_pool`.
    ///
    /// If the org's watermark is in `ForcePrimary` state (after a post-commit LSN capture error),
    /// bypasses the standby replica and routes directly to primary (`PrimaryFallback`).
    /// Otherwise takes the monotonic maximum of any explicit `min_commit_lsn` and the org's
    /// cached post-commit watermark (or falls back to primary if neither is valid).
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
        let effective_lsn = if self.is_watermark_force_primary(org_id) {
            None
        } else {
            let cached = self.latest_post_commit_lsn(org_id);
            match min_commit_lsn {
                Some(raw_req) => normalize_pg19_wal_lsn(raw_req).map(|req_norm| match cached {
                    Some(cached_norm)
                        if lsn_to_u64(&cached_norm).unwrap_or(0)
                            > lsn_to_u64(&req_norm).unwrap_or(0) =>
                    {
                        cached_norm
                    }
                    _ => req_norm,
                }),
                None => cached,
            }
        };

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
            crate::cqrs_adapters::current_pg_sandbox_mode(),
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
