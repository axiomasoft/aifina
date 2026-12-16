//! Live PostgreSQL 19.0 + `proptest` integration suite for `aifina-store-pg` (`P2.1`):
//! - 9 cluster roles (`NOSUPERUSER`, `NOBYPASSRLS`, `NOLOGIN` split, `Noisy Neighbor Shield`)
//! - 11 Control Plane `aifina_cp` tables + views + hardened column privileges + CAS functions
//! - `proptest` (`>= 300` cases) for Holding/Partner Affinity & Shared Pod caps + 4 boundary triggers
//! - Live concurrent CP allocation & idempotent retry
//! - `FORCE RLS` cross-org isolation under `aifina_runtime` & `aifina_worker` (missing/wrong/reused)
//! - `PlacementRouter` stale L1 epoch -> `55000 AXIOMA_PLACEMENT_FENCED` rollback + reload
//! - `sqlx #4423` cancel-safe `after_release`, TX1/TX2 co-commit (`OutboxPort`), PG 19 T14
//! - `t07_safe_chunk_rows` (`2_500` rows x `40` cols = `7` chunks)
//! - Direct `:5432` `aifina_migrator` `REPACK (CONCURRENTLY)` on verified child partitions only.

use std::collections::BTreeSet;
use std::str::FromStr;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PrefixedUlid, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_ports::{CustodyHoldMode, FileCustodyPort, OutboxEvent, OutboxPort};
use aifina_store_pg::control_plane::{
    AffinityAllocator, EvacuationTrigger, OrgMetrics, Pg19PodMaintenanceCoordinator,
    PlacementAllocationRequest, PodCatalogEntry, PodStatus, PodTierKind, TenantAccountRecord,
    TenantPodRepo, TierPlan, allocate_and_persist_placement, apply_control_plane_migrations,
};
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, DATA_PLANE_P27_PARTNER_TX2_DDL_SQL, DataPlanePoolFactory,
    IdempotentClaimOutcome, OutboxCursor, PerOrgTokenBucket, PgCommandUnitOfWork, PgFileCustody,
    PgStoreError, PlacementFreezeState, PlacementRouter, PodRoute, PoolFactoryConfig, PoolProfile,
    ReadRouteTarget, TenantPrologueCtx, batch_insert_outbox_chunked,
    batch_insert_outbox_chunked_on_worker, claim_cmd_receipt_pg19, claim_idempotency_lease_pg19,
    enqueue_outbox_event_on_conn, list_pending_outbox_dynamic, list_pending_outbox_with_cursor,
    t07_safe_chunk_rows,
};
use proptest::prelude::*;
use sea_query::{ColumnDef, Iden, PostgresQueryBuilder, Query, Table};
use sea_query_sqlx::SqlxBinder;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool, Row};

const CLUSTER_INIT_SQL: &str =
    include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");
const PG19_BOOTSTRAP_SQL: &str = include_str!(
    "../../../plan/examples/migrations/0001_pg19_roles_gucs_and_paired_rls_helpers.sql"
);

struct ControlPlaneDb {
    _server: Option<aifina_testkit::TestPg19>,
    host: String,
    port: u16,
    db_name: String,
    super_pw: String,
}

impl ControlPlaneDb {
    fn start() -> Result<Self, String> {
        if let (Ok(host), Ok(port), Ok(db_name), Ok(super_pw)) = (
            std::env::var("AIFINA_PG19_HOST"),
            std::env::var("AIFINA_PG19_PORT"),
            std::env::var("AIFINA_PG19_DB"),
            std::env::var("AIFINA_PG19_SUPER_PW"),
        ) {
            return Ok(Self {
                _server: None,
                host,
                port: port.parse().map_err(|e| format!("bad port: {e}"))?,
                db_name,
                super_pw,
            });
        }
        let db_name = "aifina_store_test".to_owned();
        let super_pw = "aifina_test_pw".to_owned();
        let server = aifina_testkit::TestPg19::start_with_settings(
            "control-plane",
            &db_name,
            &super_pw,
            &[
                "default_toast_compression=lz4",
                "wal_writer_delay=10ms",
                "wal_writer_flush_after=0",
            ],
        )?;
        Ok(Self {
            port: server.port(),
            _server: Some(server),
            host: "127.0.0.1".to_owned(),
            db_name,
            super_pw,
        })
    }

    fn dsn(&self, user: &str, password: &str) -> String {
        format!(
            "postgres://{user}:{password}@{}:{}/{}",
            self.host, self.port, self.db_name
        )
    }
}

fn shared_pg19() -> Result<&'static ControlPlaneDb, String> {
    static SERVER: OnceLock<Result<ControlPlaneDb, String>> = OnceLock::new();
    SERVER
        .get_or_init(ControlPlaneDb::start)
        .as_ref()
        .map_err(Clone::clone)
}
static WAL_LSN_FN_LOCK: OnceLock<tokio::sync::RwLock<()>> = OnceLock::new();

fn wal_lsn_fn_lock() -> &'static tokio::sync::RwLock<()> {
    WAL_LSN_FN_LOCK.get_or_init(|| tokio::sync::RwLock::new(()))
}

async fn connect_raw(dsn: &str, max_conns: u32) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    PgPoolOptions::new()
        .max_connections(max_conns)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

async fn bootstrap_pg19(pg: &ControlPlaneDb) -> Result<PgPool, String> {
    static INITIALIZED: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    let su_pool = connect_raw(&pg.dsn("postgres", &pg.super_pw), 8).await?;
    INITIALIZED.get_or_try_init(|| async {
        sqlx::raw_sql(AssertSqlSafe(CLUSTER_INIT_SQL.to_owned()))
            .execute(&su_pool)
            .await
            .map_err(|e| format!("cluster init failed: {e}"))?;
        // Blocker 4 invariant: 00_cluster_roles_and_extensions.sql MUST NOT install hardcoded passwords!
        let roles_with_pw: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_authid
             WHERE rolname IN ('aifina_migrator', 'aifina_runtime', 'aifina_worker', 'aifina_cp_runtime', 'aifina_replicator')
               AND rolpassword IS NOT NULL",
        )
        .fetch_one(&su_pool)
        .await
        .map_err(|e| format!("pg_authid check failed: {e}"))?;
        assert_eq!(
            roles_with_pw, 0,
            "00_cluster_roles_and_extensions.sql must not install hardcoded login passwords"
        );
        sqlx::raw_sql(
            "ALTER ROLE aifina_migrator   WITH PASSWORD 'aifina_migrator_dev';
             ALTER ROLE aifina_runtime    WITH PASSWORD 'aifina_runtime_dev';
             ALTER ROLE aifina_worker     WITH PASSWORD 'aifina_worker_dev';
             ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_runtime_dev';
             ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_replicator_dev';",
        )
        .execute(&su_pool)
        .await
        .map_err(|e| format!("test role password setup failed: {e}"))?;
        sqlx::raw_sql(AssertSqlSafe(PG19_BOOTSTRAP_SQL.to_owned()))
            .execute(&su_pool)
            .await
            .map_err(|e| format!("bootstrap failed: {e}"))?;
        sqlx::raw_sql(
            "INSERT INTO public.ref_currency (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at)
             VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000)
             ON CONFLICT (code) DO NOTHING;",
        )
        .execute(&su_pool)
        .await
        .map_err(|e| format!("ref_currency seed failed: {e}"))?;
        apply_control_plane_migrations(&su_pool)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::raw_sql(AssertSqlSafe(DATA_PLANE_IDEMPOTENCY_DDL_SQL.to_owned()))
            .execute(&su_pool)
            .await
            .map_err(|e| format!("dp idempotency ddl failed: {e}"))?;
        // Installs the deferred `axioma.authz_valid_until` commit guard on `sys_outbox` and
        // `cmd_receipt`, which the unit-of-work deadline test relies on.
        sqlx::raw_sql(AssertSqlSafe(DATA_PLANE_P27_PARTNER_TX2_DDL_SQL.to_owned()))
            .execute(&su_pool)
            .await
            .map_err(|e| format!("dp authz deadline guard ddl failed: {e}"))?;
        Ok::<(), String>(())
    }).await?;
    Ok(su_pool)
}

fn make_ctx(ten_seq: u64, org_seq: u64) -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::from_parts(1_775_100_000_000, 0, ten_seq),
        org_id: OrgId::from_parts(1_775_100_000_000, 0, org_seq),
        actor_id: ActorId::from_parts(1_775_100_000_000, 0, 1),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1_775_100_000_000, 0, 1),
        active_role_id: "chief_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

#[path = "control_plane_ddl_and_affinity/allocation_policy.rs"]
mod allocation_policy;

#[path = "control_plane_ddl_and_affinity/batch_insert.rs"]
mod batch_insert;

#[path = "control_plane_ddl_and_affinity/catalog_permissions.rs"]
mod catalog_permissions;

#[path = "control_plane_ddl_and_affinity/cluster_roles.rs"]
mod cluster_roles;

#[path = "control_plane_ddl_and_affinity/concurrent_allocation.rs"]
mod concurrent_allocation;

#[path = "control_plane_ddl_and_affinity/connection_cancellation.rs"]
mod connection_cancellation;

#[path = "control_plane_ddl_and_affinity/file_custody.rs"]
mod file_custody;

#[path = "control_plane_ddl_and_affinity/idempotent_transactions.rs"]
mod idempotent_transactions;

#[path = "control_plane_ddl_and_affinity/outbox_cursor.rs"]
mod outbox_cursor;

#[path = "control_plane_ddl_and_affinity/partition_maintenance.rs"]
mod partition_maintenance;

#[path = "control_plane_ddl_and_affinity/partner_affinity.rs"]
mod partner_affinity;

#[path = "control_plane_ddl_and_affinity/placement_fencing.rs"]
mod placement_fencing;

#[path = "control_plane_ddl_and_affinity/tenant_isolation.rs"]
mod tenant_isolation;
