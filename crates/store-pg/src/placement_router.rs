//! `PlacementRouter`: L1 route hint cache (`placement_epoch`), fenced write execution
//! (`SQLSTATE 55000 AXIOMA_PLACEMENT_FENCED` rollback + invalidate + reload + retry admission
//! enforcement), post-commit WAL LSN watermark tracking (fail-closed on LSN capture errors),
//! PG 19 `WAIT FOR LSN` (`MODE 'standby_replay'`) with transparent primary fallback, isolated
//! [`WorkerPool`] registry, and atomic PG `cmd_receipt` + `sys_outbox` TX1/TX2 helpers.

mod atomic_write;
mod fenced_write;
mod idempotency;
mod partner_authorization;
mod route_cache;
mod standby;
use standby::lsn_to_u64;
pub use standby::{acquire_consistent_ro_or_primary, normalize_pg19_wal_lsn, parse_valid_pg_lsn};

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use ed25519_dalek::VerifyingKey;
use aifina_core::TenantCtx;
use aifina_ports::{BoxFuture, OutboxEvent};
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

    /// Returns `true` if no boot-verification predicate is installed or if the installed
    /// predicate accepts `(org_id, pod_id, placement_epoch)`.
    #[must_use]
    pub fn is_route_boot_verified(&self, org_id: &str, pod_id: &str, placement_epoch: i64) -> bool {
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
}
