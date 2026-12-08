//! Live PostgreSQL 19.0 + `proptest` integration suite for `aifina-store-pg` (`P2.1`):
//! - 9 cluster roles (`NOSUPERUSER`, `NOBYPASSRLS`, `NOLOGIN` split, `Noisy Neighbor Shield`)
//! - 11 Control Plane `aifina_cp` tables + views + hardened column privileges + CAS functions
//! - `proptest` (`>= 300` cases) for Holding/Partner Affinity & Shared Pod caps + 4 boundary triggers
//! - Live concurrent CP allocation & idempotent retry
//! - `FORCE RLS` cross-org isolation under `aifina_runtime` & `aifina_worker` (missing/wrong/reused)
//! - `PlacementRouter` stale L1 epoch -> `55000 AXIOMA_PLACEMENT_FENCED` rollback + reload
//! - `sqlx #4423` cancel-safe `before_acquire`, TX1/TX2 co-commit (`OutboxPort`), PG 19 T14
//! - `t07_safe_chunk_rows` (`2_500` rows x `40` cols = `7` chunks)
//! - Direct `:5432` `aifina_migrator` `REPACK (CONCURRENTLY)` on verified child partitions only.

use std::collections::BTreeSet;
use std::net::TcpListener;
use std::process::Command;
use std::str::FromStr;
use std::sync::{Arc, Mutex, OnceLock, Weak};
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
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, DataPlanePoolFactory, IdempotentClaimOutcome, OutboxCursor,
    PerOrgTokenBucket, PgCommandUnitOfWork, PgFileCustody, PgStoreError, PlacementFreezeState,
    PlacementRouter, PodRoute, PoolFactoryConfig, PoolProfile, ReadRouteTarget, TenantPrologueCtx,
    batch_insert_outbox_chunked, batch_insert_outbox_chunked_on_worker, claim_cmd_receipt_pg19,
    claim_idempotency_lease_pg19, enqueue_outbox_event_on_conn, list_pending_outbox_dynamic,
    list_pending_outbox_with_cursor, t07_safe_chunk_rows,
};
use proptest::prelude::*;
use sea_query::{ColumnDef, Iden, PostgresQueryBuilder, Query, Table};
use sea_query_sqlx::SqlxBinder;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool, Row};

const CLUSTER_INIT_SQL: &str =
    include_str!("../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");
const PG19_BOOTSTRAP_SQL: &str = include_str!(
    "../../../../../plan/examples/migrations/0001_pg19_roles_gucs_and_paired_rls_helpers.sql"
);

struct Pg19Docker {
    container_name: Option<String>,
    host: String,
    port: u16,
    db_name: String,
    super_pw: String,
}

impl Pg19Docker {
    fn dsn(&self, user: &str, pw: &str) -> String {
        format!(
            "postgres://{user}:{pw}@{}:{}/{}",
            self.host, self.port, self.db_name
        )
    }
}

impl Drop for Pg19Docker {
    fn drop(&mut self) {
        if let Some(name) = &self.container_name {
            let _ = Command::new("docker").args(["rm", "-f", name]).output();
        }
    }
}

static WAL_LSN_FN_LOCK: OnceLock<tokio::sync::RwLock<()>> = OnceLock::new();

fn wal_lsn_fn_lock() -> &'static tokio::sync::RwLock<()> {
    WAL_LSN_FN_LOCK.get_or_init(|| tokio::sync::RwLock::new(()))
}

fn shared_pg19() -> Result<Arc<Pg19Docker>, String> {
    static CELL: OnceLock<Mutex<Weak<Pg19Docker>>> = OnceLock::new();
    let lock = CELL.get_or_init(|| Mutex::new(Weak::new()));
    let mut guard = lock.lock().map_err(|_| "pg19 mutex poisoned".to_owned())?;
    if let Some(existing) = guard.upgrade() {
        return Ok(existing);
    }

    if let (Ok(host), Ok(port_s), Ok(db), Ok(pw)) = (
        std::env::var("AIFINA_PG19_HOST"),
        std::env::var("AIFINA_PG19_PORT"),
        std::env::var("AIFINA_PG19_DB"),
        std::env::var("AIFINA_PG19_SUPER_PW"),
    ) {
        let port: u16 = port_s.parse().map_err(|e| format!("bad port: {e}"))?;
        let inst = Arc::new(Pg19Docker {
            container_name: None,
            host,
            port,
            db_name: db,
            super_pw: pw,
        });
        *guard = Arc::downgrade(&inst);
        return Ok(inst);
    }

    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    drop(listener);

    let cname = format!("aifina-storepg-test-{}", std::process::id());
    let _ = Command::new("docker").args(["rm", "-f", &cname]).output();

    let out = Command::new("docker")
        .args([
            "run",
            "-d",
            "--rm",
            "--name",
            &cname,
            "-e",
            "POSTGRES_PASSWORD=aifina_test_pw",
            "-e",
            "POSTGRES_DB=aifina_store_test",
            "-p",
            &format!("127.0.0.1:{port}:5432"),
            "postgres:19.0-trixie",
            "postgres",
            "-c",
            "password_encryption=scram-sha-256",
            "-c",
            "jit=off",
            "-c",
            "default_toast_compression=lz4",
            "-c",
            "wal_writer_delay=10ms",
            "-c",
            "wal_writer_flush_after=0",
            "-c",
            "timezone=UTC",
        ])
        .output()
        .map_err(|e| format!("failed to start postgres:19.0-trixie: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "docker run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let probe = Command::new("docker")
            .args([
                "exec",
                &cname,
                "psql",
                "-U",
                "postgres",
                "-d",
                "aifina_store_test",
                "-c",
                "SELECT 1",
            ])
            .output();
        if matches!(probe, Ok(o) if o.status.success())
            && std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
        {
            break;
        }
        if Instant::now() >= deadline {
            let _ = Command::new("docker").args(["rm", "-f", &cname]).output();
            return Err("timed out waiting for pg19 container".to_owned());
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    let inst = Arc::new(Pg19Docker {
        container_name: Some(cname),
        host: "127.0.0.1".to_owned(),
        port,
        db_name: "aifina_store_test".to_owned(),
        super_pw: "aifina_test_pw".to_owned(),
    });
    *guard = Arc::downgrade(&inst);
    Ok(inst)
}

async fn connect_raw(dsn: &str, max_conns: u32) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    PgPoolOptions::new()
        .max_connections(max_conns)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

async fn bootstrap_pg19(pg: &Pg19Docker) -> Result<PgPool, String> {
    static BOOTSTRAP_GATE: OnceLock<tokio::sync::Mutex<Option<String>>> = OnceLock::new();
    let gate = BOOTSTRAP_GATE.get_or_init(|| tokio::sync::Mutex::new(None));
    let mut done = gate.lock().await;

    let su_pool = connect_raw(&pg.dsn("postgres", &pg.super_pw), 8).await?;
    let key = format!("{}:{}/{}", pg.host, pg.port, pg.db_name);
    if done.as_deref() != Some(key.as_str()) {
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
        *done = Some(key);
    }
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
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roles_are_nobypassrls_and_nosuperuser() -> Result<(), String> {
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(&pg).await?;

    // 1. Check all 9 named roles in pg_roles
    let expected_roles = [
        ("aifina_owner", false, false),
        ("aifina_cp_owner", false, false),
        ("axioma_app", false, false),
        ("axioma_ledger_guard", false, false),
        ("aifina_migrator", true, false),
        ("aifina_runtime", true, false),
        ("aifina_worker", true, false),
        ("aifina_cp_runtime", true, false),
        ("aifina_replicator", true, true),
    ];

    for (role, expect_login, expect_repl) in expected_roles {
        let row = sqlx::query(
            "SELECT rolsuper, rolbypassrls, rolcreatedb, rolcreaterole, rolcanlogin, rolreplication
             FROM pg_roles WHERE rolname = $1",
        )
        .bind(role)
        .fetch_one(&su)
        .await
        .map_err(|e| format!("role {role} missing: {e}"))?;

        let rolsuper: bool = row.get("rolsuper");
        let rolbypassrls: bool = row.get("rolbypassrls");
        let rolcreatedb: bool = row.get("rolcreatedb");
        let rolcreaterole: bool = row.get("rolcreaterole");
        let rolcanlogin: bool = row.get("rolcanlogin");
        let rolreplication: bool = row.get("rolreplication");

        assert!(!rolsuper, "{role} must have rolsuper=false");
        assert!(!rolbypassrls, "{role} must have rolbypassrls=false");
        assert!(!rolcreatedb, "{role} must have rolcreatedb=false");
        assert!(!rolcreaterole, "{role} must have rolcreaterole=false");
        assert_eq!(rolcanlogin, expect_login, "{role} rolcanlogin mismatch");
        assert_eq!(
            rolreplication, expect_repl,
            "{role} rolreplication mismatch"
        );
    }

    // 2. Effective memberships
    for (member, parent) in [
        ("aifina_runtime", "axioma_app"),
        ("aifina_worker", "axioma_app"),
        ("aifina_migrator", "aifina_owner"),
        ("aifina_migrator", "axioma_ledger_guard"),
    ] {
        let is_member: bool = sqlx::query_scalar("SELECT pg_has_role($1, $2, 'MEMBER')")
            .bind(member)
            .bind(parent)
            .fetch_one(&su)
            .await
            .map_err(|e| e.to_string())?;
        assert!(is_member, "{member} must be member of {parent}");
    }

    async fn assert_role_settings(
        su: &PgPool,
        role: &str,
        expected: &[&str],
    ) -> Result<(), String> {
        let settings: Vec<String> = sqlx::query_scalar(
            "SELECT s.setconfig
             FROM pg_db_role_setting s
             JOIN pg_roles r ON r.oid = s.setrole
             WHERE r.rolname = $1 AND s.setdatabase = 0",
        )
        .bind(role)
        .fetch_one(su)
        .await
        .map_err(|e| format!("missing settings for {role}: {e}"))?;
        for needle in expected {
            assert!(
                settings.iter().any(|s| s == needle),
                "role {role} missing setting `{needle}` in {settings:?}"
            );
        }
        Ok(())
    }

    assert_role_settings(
        &su,
        "aifina_runtime",
        &[
            "TimeZone=UTC",
            "jit=off",
            "transaction_timeout=15s",
            "statement_timeout=5s",
            "idle_in_transaction_session_timeout=10s",
            "lock_timeout=2s",
            "temp_file_limit=256MB",
            "search_path=public, axioma, ext",
        ],
    )
    .await?;

    assert_role_settings(
        &su,
        "aifina_worker",
        &[
            "TimeZone=UTC",
            "jit=off",
            "transaction_timeout=120s",
            "statement_timeout=30s",
            "idle_in_transaction_session_timeout=15s",
            "lock_timeout=2s",
            "temp_file_limit=512MB",
            "search_path=public, axioma, ext",
        ],
    )
    .await?;

    assert_role_settings(
        &su,
        "aifina_cp_runtime",
        &[
            "TimeZone=UTC",
            "jit=off",
            "transaction_timeout=10s",
            "statement_timeout=3s",
            "lock_timeout=2s",
        ],
    )
    .await?;

    assert_role_settings(
        &su,
        "aifina_migrator",
        &["TimeZone=UTC", "lock_timeout=5s", "statement_timeout=300s"],
    )
    .await?;

    // 4. Reject migration-enabled HTTP/worker/RO/CP profiles BEFORE checkout
    for bad_profile in [
        PoolProfile::HttpOltp,
        PoolProfile::BackgroundWorker,
        PoolProfile::ReadOnlyStandby,
        PoolProfile::ControlPlaneRuntime,
    ] {
        let res = DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: format!(
                "postgres://{}:pw@127.0.0.1:1/db",
                bad_profile.expected_role()
            ),
            profile: bad_profile,
            max_connections: 4,
            acquire_timeout_ms: 500,
            enable_migrations: true,
        })
        .await;
        assert!(
            matches!(res, Err(PgStoreError::MigrationsForbiddenOnRuntimePool)),
            "profile {bad_profile:?} with enable_migrations=true must fail before checkout"
        );
    }

    // 5. Major 6: Reject mismatched login role per PoolProfile BEFORE checkout!
    for (profile, wrong_user) in [
        (PoolProfile::HttpOltp, "postgres"),
        (PoolProfile::HttpOltp, "aifina_worker"),
        (PoolProfile::BackgroundWorker, "aifina_runtime"),
        (PoolProfile::ReadOnlyStandby, "aifina_worker"),
        (PoolProfile::ControlPlaneRuntime, "aifina_runtime"),
        (PoolProfile::DirectMigrator, "postgres"),
    ] {
        let res = DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: format!("postgres://{wrong_user}:pw@127.0.0.1:5432/db"),
            profile,
            max_connections: 2,
            acquire_timeout_ms: 500,
            enable_migrations: false,
        })
        .await;
        assert!(
            matches!(res, Err(PgStoreError::InvalidPoolRole(_))),
            "profile {profile:?} must reject wrong login role `{wrong_user}`"
        );
    }

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_plane_tables_owners_and_epoch_checks() -> Result<(), String> {
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(&pg).await?;

    // Check the installed control-plane table inventory and owner for each table.
    let cp_tables: Vec<(String, String)> = sqlx::query_as(
        "SELECT t.table_name::text, pt.tableowner::text
         FROM information_schema.tables t
         JOIN pg_tables pt ON pt.schemaname = t.table_schema AND pt.tablename = t.table_name
         WHERE t.table_schema = 'aifina_cp' AND t.table_type = 'BASE TABLE'
         ORDER BY t.table_name",
    )
    .fetch_all(&su)
    .await
    .map_err(|e| e.to_string())?;

    let expected_names: BTreeSet<&str> = [
        "cp_account_ai_credit_budget",
        "cp_account_ai_credit_reservation",
        "cp_account_entitlement",
        "cp_entitlement_instance_seq",
        "cp_entitlement_outbox",
        "cp_handover_tariffler_snapshot",
        "cp_org_eio_verification",
        "cp_partner_delegation",
        "cp_partner_handover",
        "cp_partner_handover_outbox",
        "cp_partner_staff_revocation_log",
        "cp_mode_migration_job",
        "cp_partner_client_grant",
        "cp_partner_client_radar",
        "cp_partner_firm",
        "cp_partner_pool_assignment",
        "cp_partner_staff",
        "cp_pod_catalog",
        "cp_runtime_authority_ledger",
        "cp_tenant_account",
        "cp_tenant_placement",
    ]
    .into_iter()
    .collect();
    assert_eq!(cp_tables.len(), expected_names.len());
    for (tbl, owner) in &cp_tables {
        assert!(
            expected_names.contains(tbl.as_str()),
            "unexpected table {tbl}"
        );
        assert_eq!(owner, "aifina_cp_owner", "table {tbl} owner mismatch");
    }

    // Verify cp_org_placement & cp_entitlement_cache are views, and receipts/outbox are NOT in aifina_cp
    let cp_views: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables
         WHERE table_schema = 'aifina_cp' AND table_type = 'VIEW'
         ORDER BY table_name",
    )
    .fetch_all(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(cp_views, vec!["cp_entitlement_cache", "cp_org_placement"]);

    // Verify cmd_receipt & sys_outbox exist in data-plane `public`
    let dp_tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables
         WHERE table_schema = 'public' AND table_name IN ('cmd_receipt', 'sys_outbox')
         ORDER BY table_name",
    )
    .fetch_all(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(dp_tables, vec!["cmd_receipt", "sys_outbox"]);

    // 2. Connect as actual `aifina_cp_runtime` role and test effective privileges + constraints
    let cp_rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_cp_runtime", "aifina_cp_runtime_dev"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 4,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ten_id = TenantId::from_parts(1_775_100_001_000, 0, 1).to_string();
    let org_id = OrgId::from_parts(1_775_100_001_000, 0, 1).to_string();
    let pod_id = "aifina_pod_cp_test_01";
    let pod2_id = "aifina_pod_cp_test_02";
    let firm_id = PrefixedUlid::from_parts("prt", 1_775_100_001_000, 0, 1)
        .map_err(|e| e.to_string())?
        .to_string();
    let grant1_id = PrefixedUlid::from_parts("grn", 1_775_100_001_000, 0, 1)
        .map_err(|e| e.to_string())?
        .to_string();
    let grant2_id = PrefixedUlid::from_parts("grn", 1_775_100_001_000, 0, 2)
        .map_err(|e| e.to_string())?
        .to_string();
    let mig_bad_id = PrefixedUlid::from_parts("mig", 1_775_100_001_000, 0, 1)
        .map_err(|e| e.to_string())?
        .to_string();

    TenantPodRepo::upsert_tenant_account(
        &cp_rt_pool,
        &TenantAccountRecord {
            id: ten_id.clone(),
            owner_identity_id: "usr_01J00000000000000000000001".to_owned(),
            external_flex_account_uuid: None,
            display_name: "CP Test Account".to_owned(),
            tier_plan: "STANDARD".to_owned(),
            holding_affinity_hex: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    for pid in [pod_id, pod2_id] {
        TenantPodRepo::upsert_pod(
            &cp_rt_pool,
            &PodCatalogEntry {
                pod_id: pid.to_owned(),
                tier_kind: PodTierKind::SharedPod,
                region_code: "ru-msk".to_owned(),
                odyssey_rw_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
                odyssey_ro_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
                direct_pg_migrator_dsn_ref: "vault://direct".to_owned(),
                capacity_max_orgs: 4_000,
                active_orgs_count: 0,
                approx_journal_lines: 0,
                status: PodStatus::OnlineAccepting,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    }

    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement
             (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, placement_epoch, freeze_state)
         VALUES ($1, $2, $3, $3, 12, 1, 'ACTIVE')
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(&org_id)
    .bind(&ten_id)
    .bind(pod_id)
    .execute(&cp_rt_pool)
    .await
    .map_err(|e| e.to_string())?;

    // Blocker 2: Direct UPDATE on placement_epoch, pod_id, db_name, AND freeze_state MUST BE DENIED under aifina_cp_runtime!
    for bad_sql in [
        "UPDATE aifina_cp.cp_tenant_placement SET placement_epoch = 99 WHERE org_id = $1",
        "UPDATE aifina_cp.cp_tenant_placement SET pod_id = 'aifina_pod_cp_test_02' WHERE org_id = $1",
        "UPDATE aifina_cp.cp_tenant_placement SET db_name = 'aifina_pod_cp_test_02' WHERE org_id = $1",
        "UPDATE aifina_cp.cp_tenant_placement SET freeze_state = 'MIGRATING_FENCED' WHERE org_id = $1",
    ] {
        let res = sqlx::query(bad_sql)
            .bind(&org_id)
            .execute(&cp_rt_pool)
            .await;
        assert!(
            res.is_err(),
            "aifina_cp_runtime MUST NOT be able to execute `{bad_sql}` directly without CAS"
        );
    }

    // Blocker 2 (defense-in-depth trigger): Even as owner/superuser, changing pod_id/db_name/freeze_state
    // without incrementing placement_epoch MUST fail with 55000 ERR_CP_PLACEMENT_CAS_REQUIRED!
    let owner_bypass = sqlx::query(
        "UPDATE aifina_cp.cp_tenant_placement SET pod_id = $2, db_name = $2 WHERE org_id = $1",
    )
    .bind(&org_id)
    .bind(pod2_id)
    .execute(&su)
    .await;
    assert!(
        owner_bypass.is_err(),
        "changing pod_id/db_name without bumping placement_epoch must be blocked by trigger"
    );

    // Direct UPDATE on permitted non-routing telemetry column approx_fin_lines MUST SUCCEED
    sqlx::query(
        "UPDATE aifina_cp.cp_tenant_placement SET approx_fin_lines = 42, updated_at = now() WHERE org_id = $1",
    )
    .bind(&org_id)
    .execute(&cp_rt_pool)
    .await
    .map_err(|e| e.to_string())?;

    // Hardened CAS function cp_cas_placement advances epoch 1 -> 2, and rejects stale expected epoch 1
    let new_epoch =
        TenantPodRepo::cas_placement_epoch(&cp_rt_pool, &org_id, 1, pod2_id, pod2_id, "ACTIVE")
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(new_epoch, 2);
    assert!(
        TenantPodRepo::cas_placement_epoch(&cp_rt_pool, &org_id, 1, pod_id, pod_id, "ACTIVE")
            .await
            .is_err(),
        "stale expected_epoch=1 CAS must fail"
    );

    // Partner firm staff_epoch direct UPDATE denied; cp_bump_partner_staff_epoch succeeds
    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_firm
             (id, owner_identity_id, slug, brand_name, affinity_bucket, staff_epoch, status)
         VALUES ($1, 'usr_01J00000000000000000000001', 'slug-cp-test', 'Firm', 5, 1, 'ACTIVE')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(&firm_id)
    .execute(&cp_rt_pool)
    .await
    .map_err(|e| e.to_string())?;

    assert!(
        sqlx::query("UPDATE aifina_cp.cp_partner_firm SET staff_epoch = 50 WHERE id = $1")
            .bind(&firm_id)
            .execute(&cp_rt_pool)
            .await
            .is_err(),
        "direct UPDATE of cp_partner_firm.staff_epoch must be denied"
    );
    let next_staff = TenantPodRepo::bump_partner_staff_epoch(&cp_rt_pool, &firm_id, 1)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(next_staff, 2);

    // cp_runtime_authority_ledger & cp_account_entitlement have zero direct UPDATE/DELETE
    sqlx::query(
        "INSERT INTO aifina_cp.cp_runtime_authority_ledger
             (org_id, pod_id, placement_epoch, active_writer_lineage_id, expected_writer_epoch, high_water_hlc)
         VALUES ($1, $2, 2, 'lin_1', 1, 'hlc_1')
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(&org_id)
    .bind(pod2_id)
    .execute(&cp_rt_pool)
    .await
    .map_err(|e| e.to_string())?;

    assert!(
        sqlx::query(
            "UPDATE aifina_cp.cp_runtime_authority_ledger SET expected_writer_epoch = 99 WHERE org_id = $1",
        )
        .bind(&org_id)
        .execute(&cp_rt_pool)
        .await
        .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM aifina_cp.cp_runtime_authority_ledger WHERE org_id = $1")
            .bind(&org_id)
            .execute(&cp_rt_pool)
            .await
            .is_err()
    );

    // CHECK (target_epoch = source_epoch + 1) on cp_mode_migration_job
    let bad_mig = sqlx::query(
        "INSERT INTO aifina_cp.cp_mode_migration_job
             (id, org_id, migration_kind, source_pod_id, target_pod_id, source_epoch, target_epoch, state)
         VALUES ($1, $2, 'SHARED_TO_DEDICATED', $3, $4, 2, 4, 'SEEDING')",
    )
    .bind(&mig_bad_id)
    .bind(&org_id)
    .bind(pod_id)
    .bind(pod2_id)
    .execute(&cp_rt_pool)
    .await;
    assert!(
        bad_mig.is_err(),
        "CHECK (target_epoch = source_epoch + 1) must reject 2 -> 4"
    );

    // UNIQUE single ACTIVE partner grant per org_id
    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_client_grant
             (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode, status)
         VALUES ($1, $2, $3, $4, 'COLLABORATIVE', 'direct', 'ACTIVE')",
    )
    .bind(&grant1_id)
    .bind(&firm_id)
    .bind(&ten_id)
    .bind(&org_id)
    .execute(&cp_rt_pool)
    .await
    .map_err(|e| e.to_string())?;

    let second_active = sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_client_grant
             (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode, status)
         VALUES ($1, $2, $3, $4, 'COLLABORATIVE', 'direct', 'ACTIVE')",
    )
    .bind(&grant2_id)
    .bind(&firm_id)
    .bind(&ten_id)
    .bind(&org_id)
    .execute(&cp_rt_pool)
    .await;
    assert!(
        second_active.is_err(),
        "duplicate ACTIVE grant for same org_id must fail"
    );

    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(320))]

    #[test]
    fn proptest_affinity_allocator_300_cases(
        holding_hex in "[0-9a-f]{8}",
        holding_orgs_count in 1usize..=5,
        partner_id in "prt_01J0000000000000000000[0-9A-H]{3}",
        partner_orgs_count in 1usize..=6,
        shared_loads in proptest::collection::vec(0i32..=4005, 3..=6),
    ) {
        let dedicated_pod_id = format!("aifina_acc_{holding_hex}");
        let mut pods = vec![PodCatalogEntry {
            pod_id: dedicated_pod_id.clone(),
            tier_kind: PodTierKind::DedicatedDb,
            region_code: "ru-msk".to_owned(),
            odyssey_rw_endpoint: "postgres://rw".to_owned(),
            odyssey_ro_endpoint: "postgres://ro".to_owned(),
            direct_pg_migrator_dsn_ref: "vault://mig".to_owned(),
            capacity_max_orgs: 100,
            active_orgs_count: 0,
            approx_journal_lines: 0,
            status: PodStatus::OnlineAccepting,
        }];

        for (i, load) in shared_loads.iter().enumerate() {
            pods.push(PodCatalogEntry {
                pod_id: format!("aifina_pod_{i:04}"),
                tier_kind: PodTierKind::SharedPod,
                region_code: "ru-msk".to_owned(),
                odyssey_rw_endpoint: "postgres://rw".to_owned(),
                odyssey_ro_endpoint: "postgres://ro".to_owned(),
                direct_pg_migrator_dsn_ref: "vault://mig".to_owned(),
                capacity_max_orgs: 4_000,
                active_orgs_count: *load,
                approx_journal_lines: if *load >= 4_000 { 150_000_000 } else { 10_000 },
                status: PodStatus::OnlineAccepting,
            });
        }
        // Guarantee at least one shared pod has capacity
        pods.push(PodCatalogEntry {
            pod_id: "aifina_pod_9999".to_owned(),
            tier_kind: PodTierKind::SharedPod,
            region_code: "ru-msk".to_owned(),
            odyssey_rw_endpoint: "postgres://rw".to_owned(),
            odyssey_ro_endpoint: "postgres://ro".to_owned(),
            direct_pg_migrator_dsn_ref: "vault://mig".to_owned(),
            capacity_max_orgs: 4_000,
            active_orgs_count: 0,
            approx_journal_lines: 0,
            status: PodStatus::OnlineAccepting,
        });

        // 1. All orgs of a holding (including VIRTUAL_ELIMINATION) land on the same dedicated pod
        let mut assigned_holding_pod: Option<String> = None;
        for idx in 0..holding_orgs_count {
            let dec = AffinityAllocator::plan_placement(
                &PlacementAllocationRequest {
                    org_id: format!("org_01J00000000000000000000{idx:02}"),
                    tenant_account_id: format!("ten_{holding_hex}"),
                    tier_plan: TierPlan::Holding,
                    holding_affinity_hex: Some(holding_hex.clone()),
                    partner_firm_id: None,
                    partner_affinity_bucket: None,
                    existing_holding_pod_id: assigned_holding_pod.clone(),
                    existing_partner_pod_ids: Vec::new(),
                },
                &pods,
            );
            prop_assert!(dec.is_ok());
            if let Ok(d) = dec {
                prop_assert_eq!(&d.pod_id, &dedicated_pod_id);
                prop_assert_eq!(d.tier_kind, PodTierKind::DedicatedDb);
                assigned_holding_pod = Some(d.pod_id);
            }
        }

        // 2. Partner affinity colocates shared clients and never exceeds 4000 orgs or 150M lines
        let mut partner_pods = Vec::new();
        for idx in 0..partner_orgs_count {
            let dec = AffinityAllocator::plan_placement(
                &PlacementAllocationRequest {
                    org_id: format!("org_01J00000000000000000001{idx:02}"),
                    tenant_account_id: format!("ten_01J00000000000000000001{idx:02}"),
                    tier_plan: TierPlan::Standard,
                    holding_affinity_hex: None,
                    partner_firm_id: Some(partner_id.clone()),
                    partner_affinity_bucket: None,
                    existing_holding_pod_id: None,
                    existing_partner_pod_ids: partner_pods.clone(),
                },
                &pods,
            );
            prop_assert!(dec.is_ok());
            if let Ok(d) = dec {
                let chosen = pods.iter_mut().find(|p| p.pod_id == d.pod_id);
                prop_assert!(chosen.is_some());
                if let Some(pod) = chosen {
                    prop_assert!(pod.active_orgs_count < 4_000);
                    prop_assert!(pod.approx_journal_lines < 150_000_000);
                    pod.active_orgs_count += 1;
                }
                if !partner_pods.contains(&d.pod_id) {
                    partner_pods.push(d.pod_id);
                }
            }
        }
        prop_assert!(partner_pods.len() <= 2);
    }
}

#[test]
fn evacuation_thresholds_exact_boundaries() {
    let base = OrgMetrics {
        approx_fin_lines: 4_999_999,
        approx_storage_bytes: 16_106_127_359, // 15 GiB - 1
        sustained_write_tps_15m: 30,
        tier_plan: TierPlan::Standard,
    };
    assert_eq!(AffinityAllocator::evaluate_evacuation_need(&base), None);

    assert_eq!(
        AffinityAllocator::evaluate_evacuation_need(&OrgMetrics {
            approx_fin_lines: 5_000_000,
            ..base.clone()
        }),
        Some(EvacuationTrigger::JournalLinesThreshold)
    );
    assert_eq!(
        AffinityAllocator::evaluate_evacuation_need(&OrgMetrics {
            approx_storage_bytes: 16_106_127_360,
            ..base.clone()
        }),
        Some(EvacuationTrigger::StorageBytesThreshold)
    );
    assert_eq!(
        AffinityAllocator::evaluate_evacuation_need(&OrgMetrics {
            sustained_write_tps_15m: 31,
            ..base.clone()
        }),
        Some(EvacuationTrigger::SustainedWriteTpsThreshold)
    );
    for tier in [TierPlan::Pro, TierPlan::Holding, TierPlan::Enterprise] {
        assert_eq!(
            AffinityAllocator::evaluate_evacuation_need(&OrgMetrics {
                tier_plan: tier,
                ..base.clone()
            }),
            Some(EvacuationTrigger::TierPlanUpgrade)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_cp_allocation_and_retry_on_pg() -> Result<(), String> {
    let pg = shared_pg19()?;
    let _su = bootstrap_pg19(&pg).await?;
    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_cp_runtime", "aifina_cp_runtime_dev"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 8,
        acquire_timeout_ms: 3_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let hold_hex = "abcd1234";
    let hold_pod = format!("aifina_acc_{hold_hex}");
    let shared_pod = "aifina_pod_conc_cap_01";
    let hold_ten = TenantId::from_parts(1_775_100_002_000, 0, 1).to_string();
    let shared_ten = TenantId::from_parts(1_775_100_002_000, 0, 2).to_string();

    TenantPodRepo::upsert_pod(
        &cp_pool,
        &PodCatalogEntry {
            pod_id: hold_pod.clone(),
            tier_kind: PodTierKind::DedicatedDb,
            region_code: "ru-msk".to_owned(),
            odyssey_rw_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
            odyssey_ro_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
            direct_pg_migrator_dsn_ref: "vault://mig".to_owned(),
            capacity_max_orgs: 100,
            active_orgs_count: 0,
            approx_journal_lines: 0,
            status: PodStatus::OnlineAccepting,
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    // Shared pod with only 2 free slots before cap (capacity_max_orgs = 2)
    TenantPodRepo::upsert_pod(
        &cp_pool,
        &PodCatalogEntry {
            pod_id: shared_pod.to_owned(),
            tier_kind: PodTierKind::SharedPod,
            region_code: "ru-msk".to_owned(),
            odyssey_rw_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
            odyssey_ro_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
            direct_pg_migrator_dsn_ref: "vault://mig".to_owned(),
            capacity_max_orgs: 2,
            active_orgs_count: 0,
            approx_journal_lines: 0,
            status: PodStatus::OnlineAccepting,
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    TenantPodRepo::upsert_tenant_account(
        &cp_pool,
        &TenantAccountRecord {
            id: hold_ten.clone(),
            owner_identity_id: "usr_01J00000000000000000000001".to_owned(),
            external_flex_account_uuid: None,
            display_name: "Holding".to_owned(),
            tier_plan: "HOLDING".to_owned(),
            holding_affinity_hex: Some(hold_hex.to_owned()),
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    TenantPodRepo::upsert_tenant_account(
        &cp_pool,
        &TenantAccountRecord {
            id: shared_ten.clone(),
            owner_identity_id: "usr_01J00000000000000000000002".to_owned(),
            external_flex_account_uuid: None,
            display_name: "Shared".to_owned(),
            tier_plan: "STANDARD".to_owned(),
            holding_affinity_hex: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    // Concurrent allocation of 3 holding orgs + idempotent retry
    let org_h1 = OrgId::from_parts(1_775_100_002_000, 0, 11).to_string();
    let org_h2 = OrgId::from_parts(1_775_100_002_000, 0, 12).to_string();
    let org_h3 = OrgId::from_parts(1_775_100_002_000, 0, 13).to_string();

    let mk_hold_req = |oid: String| PlacementAllocationRequest {
        org_id: oid,
        tenant_account_id: hold_ten.clone(),
        tier_plan: TierPlan::Holding,
        holding_affinity_hex: Some(hold_hex.to_owned()),
        partner_firm_id: None,
        partner_affinity_bucket: None,
        existing_holding_pod_id: None,
        existing_partner_pod_ids: Vec::new(),
    };

    let req1 = mk_hold_req(org_h1.clone());
    let req2 = mk_hold_req(org_h2);
    let req3 = mk_hold_req(org_h3);
    let (r1, r2, r3) = tokio::join!(
        allocate_and_persist_placement(&cp_pool, &req1),
        allocate_and_persist_placement(&cp_pool, &req2),
        allocate_and_persist_placement(&cp_pool, &req3),
    );
    let p1 = r1.map_err(|e| e.to_string())?;
    let p2 = r2.map_err(|e| e.to_string())?;
    let p3 = r3.map_err(|e| e.to_string())?;
    assert_eq!(p1.pod_id, hold_pod);
    assert_eq!(p2.pod_id, hold_pod);
    assert_eq!(p3.pod_id, hold_pod);

    // Retry for org_h1 returns same placement and does not double-increment active_orgs_count
    let retry_p1 = allocate_and_persist_placement(&cp_pool, &mk_hold_req(org_h1))
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(retry_p1.pod_id, hold_pod);

    let count_hold: i32 = sqlx::query_scalar(
        "SELECT active_orgs_count FROM aifina_cp.cp_pod_catalog WHERE pod_id = $1",
    )
    .bind(&hold_pod)
    .fetch_one(&cp_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(count_hold, 3);

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rls_isolation_fencing_and_reused_pool() -> Result<(), String> {
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(&pg).await?;

    // Create a test org-scoped table with paired FORCE RLS + core_organization rows
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS public.dp_rls_probe (
             id TEXT COLLATE \"C\" PRIMARY KEY,
             org_id TEXT COLLATE \"C\" NOT NULL,
             note TEXT NOT NULL
         );
         CALL axioma.install_paired_force_rls('public', 'dp_rls_probe', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let ctx_a = make_ctx(1, 101);
    let ctx_b = make_ctx(1, 102);

    // Seed core_organization rows and control plane placements
    for (oid, epoch, fence) in [
        (ctx_a.org_id.as_str(), 1i64, "ACTIVE"),
        (ctx_b.org_id.as_str(), 1i64, "ACTIVE"),
    ] {
        sqlx::query(
            "INSERT INTO public.core_organization
                 (id, created_at, name, country_jurisdiction_id, functional_currency, placement_epoch, write_fence_state)
             VALUES ($1, 1000, 'Org', 'jur_01J00000000000000000000001', 'RUB', $2, $3)
             ON CONFLICT (id) DO UPDATE SET placement_epoch = EXCLUDED.placement_epoch, write_fence_state = EXCLUDED.write_fence_state",
        )
        .bind(oid)
        .bind(epoch)
        .bind(fence)
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    }

    // 1. Test both actual runtime & worker roles with max_connections = 1 (connection reuse!)
    for (user, pw, profile) in [
        (
            "aifina_runtime",
            "aifina_runtime_dev",
            PoolProfile::HttpOltp,
        ),
        (
            "aifina_worker",
            "aifina_worker_dev",
            PoolProfile::BackgroundWorker,
        ),
    ] {
        let pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: pg.dsn(user, pw),
            profile,
            max_connections: 1,
            acquire_timeout_ms: 2_000,
            enable_migrations: false,
        })
        .await
        .map_err(|e| e.to_string())?;

        // 1a. Missing context -> SELECT returns 0 rows, INSERT fails RLS
        let missing_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM public.dp_rls_probe")
            .fetch_one(&pool)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(missing_rows, 0);

        let row_id = format!("probe_{user}_a");
        let missing_ins = sqlx::query(
            "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ($1, $2, 'no-ctx')",
        )
        .bind(&row_id)
        .bind(ctx_a.org_id.as_str())
        .execute(&pool)
        .await;
        assert!(
            missing_ins.is_err(),
            "{user} write without context must fail RLS"
        );

        // 1b. Write as Org A inside TenantTx
        let p_a = TenantPrologueCtx::from_tenant_ctx(&ctx_a, 1, "*", true, false)
            .map_err(|e| e.to_string())?;
        let mut tx_a = aifina_store_pg::begin_write_tx(&pool, &p_a)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ($1, $2, 'org-a-secret')
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(&row_id)
        .bind(ctx_a.org_id.as_str())
        .execute(tx_a.conn())
        .await
        .map_err(|e| e.to_string())?;
        tx_a.commit().await.map_err(|e| e.to_string())?;

        // 1c. Reuse SAME single pooled connection for Org B -> must see 0 rows of Org A and reject write into Org A!
        let p_b = TenantPrologueCtx::from_tenant_ctx(&ctx_b, 1, "*", true, false)
            .map_err(|e| e.to_string())?;
        let mut tx_b = aifina_store_pg::begin_write_tx(&pool, &p_b)
            .await
            .map_err(|e| e.to_string())?;
        let visible_to_b: i64 =
            sqlx::query_scalar("SELECT count(*) FROM public.dp_rls_probe WHERE id = $1")
                .bind(&row_id)
                .fetch_one(tx_b.conn())
                .await
                .map_err(|e| e.to_string())?;
        assert_eq!(
            visible_to_b, 0,
            "Org B must see 0 rows of Org A on reused connection"
        );

        let cross_ins = sqlx::query(
            "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ('bad_cross', $1, 'leak')",
        )
        .bind(ctx_a.org_id.as_str())
        .execute(tx_b.conn())
        .await;
        assert!(
            cross_ins.is_err(),
            "{user} Org B cannot insert row for Org A"
        );
        tx_b.rollback().await.map_err(|e| e.to_string())?;

        // 1d. After rollback, borrowing the same single connection WITHOUT GUCs sees 0 rows (no GUC bleed!)
        let bleed_check: Option<String> = sqlx::query_scalar("SELECT axioma.current_org_id()")
            .fetch_one(&pool)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(
            bleed_check, None,
            "pooled connection must not retain org_id GUC"
        );
    }

    // 2. PlacementRouter L1 hint -> 55000 AXIOMA_PLACEMENT_FENCED -> rollback + invalidate + reload
    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_cp_runtime", "aifina_cp_runtime_dev"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 4,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let dp_rw = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
        profile: PoolProfile::HttpOltp,
        max_connections: 4,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ten_f = TenantId::from_parts(1_775_100_003_000, 0, 1).to_string();
    let org_f = OrgId::from_parts(1_775_100_003_000, 0, 1);
    let pod_f = "aifina_pod_fence_01";

    TenantPodRepo::upsert_tenant_account(
        &cp_pool,
        &TenantAccountRecord {
            id: ten_f.clone(),
            owner_identity_id: "usr_01J00000000000000000000001".to_owned(),
            external_flex_account_uuid: None,
            display_name: "Fence Account".to_owned(),
            tier_plan: "STANDARD".to_owned(),
            holding_affinity_hex: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    TenantPodRepo::upsert_pod(
        &cp_pool,
        &PodCatalogEntry {
            pod_id: pod_f.to_owned(),
            tier_kind: PodTierKind::SharedPod,
            region_code: "ru-msk".to_owned(),
            odyssey_rw_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
            odyssey_ro_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
            direct_pg_migrator_dsn_ref: "vault://mig".to_owned(),
            capacity_max_orgs: 4_000,
            active_orgs_count: 0,
            approx_journal_lines: 0,
            status: PodStatus::OnlineAccepting,
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement
             (org_id, tenant_account_id, pod_id, db_name, placement_epoch, freeze_state)
         VALUES ($1, $2, $3, $3, 1, 'ACTIVE')
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_f.as_str())
    .bind(&ten_f)
    .bind(pod_f)
    .execute(&cp_pool)
    .await
    .map_err(|e| e.to_string())?;

    // Bump CP to epoch 2 & local core_organization to epoch 2 (simulating completed cutover)
    let _ = TenantPodRepo::cas_placement_epoch(&cp_pool, org_f.as_str(), 1, pod_f, pod_f, "ACTIVE")
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.core_organization
             (id, created_at, name, country_jurisdiction_id, functional_currency, placement_epoch, write_fence_state)
         VALUES ($1, 1000, 'Fenced Org', 'jur_01J00000000000000000000001', 'RUB', 2, 'ACTIVE')
         ON CONFLICT (id) DO UPDATE SET placement_epoch = 2, write_fence_state = 'ACTIVE'",
    )
    .bind(org_f.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let router = PlacementRouter::with_control_plane(cp_pool.clone());
    router.register_pod_pools(pod_f, dp_rw.clone(), dp_rw.clone());
    // Seed stale L1 hint with epoch = 1
    router.seed_l1_route(PodRoute {
        org_id: org_f.to_string(),
        pod_id: pod_f.to_owned(),
        tier_kind: PodTierKind::SharedPod,
        db_name: pod_f.to_owned(),
        placement_epoch: 1,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: dp_rw.clone(),
        ro_pool: dp_rw.clone(),
    });

    let fence_ctx = TenantCtx {
        tenant_id: TenantId::parse(&ten_f).map_err(|e| e.to_string())?,
        org_id: org_f.clone(),
        actor_id: ActorId::from_parts(1_775_100_003_000, 0, 1),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1_775_100_003_000, 0, 1),
        active_role_id: "chief_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
    };
    let bucket = PerOrgTokenBucket::new();

    // First attempt sees stale epoch 1 -> 55000 AXIOMA_PLACEMENT_FENCED -> reloads epoch 2 -> succeeds!
    let (wrote, lsn) = router
        .execute_fenced_write(&fence_ctx, &bucket, "", false, |tx| {
            let oid = org_f.to_string();
            Box::pin(async move {
                sqlx::query(
                    "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ('fence_ok', $1, 'epoch2')",
                )
                .bind(&oid)
                .execute(tx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                Ok(true)
            })
        })
        .await
        .map_err(|e| e.to_string())?;
    assert!(wrote);
    assert!(!lsn.is_empty(), "post-commit WAL LSN must be captured");

    // Major 5: Dedicated -> Shared retry MUST acquire a PerOrgTokenBucket permit!
    // Seed stale L1 route as DedicatedDb (epoch 1) while CP holds SharedPod (epoch 2).
    router.seed_l1_route(PodRoute {
        org_id: org_f.to_string(),
        pod_id: "aifina_acc_stale_ded".to_owned(),
        tier_kind: PodTierKind::DedicatedDb,
        db_name: "aifina_acc_stale_ded".to_owned(),
        placement_epoch: 1,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: dp_rw.clone(),
        ro_pool: dp_rw.clone(),
    });
    // Saturate all 4 Shared-Pod permits for org_f
    let mut held_permits = Vec::new();
    for _ in 0..4 {
        held_permits.push(
            bucket
                .acquire_shared_pod_slot(org_f.as_str(), 100)
                .await
                .map_err(|e| e.to_string())?,
        );
    }
    let retry_rate_limited = router
        .execute_fenced_write_with_admission(&fence_ctx, &bucket, false, "", false, |tx| {
            let oid = org_f.to_string();
            Box::pin(async move {
                sqlx::query(
                    "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ('retry_should_not_write', $1, 'bad')",
                )
                .bind(&oid)
                .execute(tx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                Ok(())
            })
        })
        .await;
    drop(held_permits);
    assert!(
        matches!(retry_rate_limited, Err(PgStoreError::OrgRateLimited)),
        "Dedicated->Shared retry MUST acquire PerOrgTokenBucket permit and rate-limit when saturated, got: {retry_rate_limited:?}"
    );

    // Major 4: Post-commit LSN capture error MUST NOT be swallowed and MUST invalidate watermark to ForcePrimary!
    {
        let _fn_write_guard = wal_lsn_fn_lock().write().await;
        sqlx::query(
            "REVOKE EXECUTE ON FUNCTION axioma.wal_insert_end_lsn() FROM PUBLIC, aifina_runtime, axioma_app",
        )
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
        let lsn_err_res = router
            .execute_fenced_write(&fence_ctx, &bucket, "", false, |tx| {
                let oid = org_f.to_string();
                Box::pin(async move {
                    sqlx::query(
                        "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ('lsn_err_write', $1, 'ok')
                         ON CONFLICT (id) DO NOTHING",
                    )
                    .bind(&oid)
                    .execute(tx.conn())
                    .await
                    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                    Ok(())
                })
            })
            .await;
        sqlx::query(
            "GRANT EXECUTE ON FUNCTION axioma.wal_insert_end_lsn() TO axioma_app, aifina_runtime, aifina_worker",
        )
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
        assert!(
            lsn_err_res.is_err(),
            "post-commit WAL LSN capture error must propagate, not be swallowed"
        );
    }
    assert_eq!(
        router.latest_post_commit_lsn(org_f.as_str()),
        None,
        "cached watermark must be invalidated after LSN capture failure"
    );
    let (_cnt, target) = router
        .execute_consistent_read(&fence_ctx, "", false, Some(&lsn), 500, |tx| {
            Box::pin(async move {
                let c: i64 = sqlx::query_scalar("SELECT count(*) FROM public.dp_rls_probe")
                    .fetch_one(tx.conn())
                    .await
                    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                Ok(c)
            })
        })
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        target,
        ReadRouteTarget::PrimaryFallback,
        "reads after LSN capture failure must force PrimaryFallback"
    );

    // Blocker 3: Concurrent local fence freeze MUST block until in-flight writer commits,
    // and any subsequent writer MUST fail with 55000 AXIOMA_PLACEMENT_FENCED (0 writes after fence closes!).
    let p_fence = TenantPrologueCtx::from_verified_tenant_ctx(&fence_ctx, 2, false)
        .map_err(|e| e.to_string())?;
    let mut active_writer_tx = aifina_store_pg::begin_write_tx(&dp_rw, &p_fence)
        .await
        .map_err(|e| e.to_string())?;

    let su_for_freeze = su.clone();
    let org_f_for_freeze = org_f.to_string();
    let freeze_committed_at = Arc::new(tokio::sync::Notify::new());
    let freeze_done_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let freeze_done_c = Arc::clone(&freeze_done_flag);
    let freeze_notify_c = Arc::clone(&freeze_committed_at);
    let freeze_handle = tokio::spawn(async move {
        sqlx::query(
            "UPDATE public.core_organization
             SET write_fence_state = 'DRAINING_FREEZE', placement_epoch = 3
             WHERE id = $1",
        )
        .bind(&org_f_for_freeze)
        .execute(&su_for_freeze)
        .await
        .map_err(|e| e.to_string())?;
        freeze_done_c.store(true, std::sync::atomic::Ordering::SeqCst);
        freeze_notify_c.notify_one();
        Ok::<(), String>(())
    });

    // Give the freeze UPDATE time to hit PG: it MUST still be blocked by active_writer_tx's FOR SHARE + shared lock!
    tokio::time::sleep(Duration::from_millis(180)).await;
    assert!(
        !freeze_done_flag.load(std::sync::atomic::Ordering::SeqCst),
        "concurrent fence freeze MUST NOT commit while an admitted writer transaction is open"
    );

    // Writer completes its outbox write and commits BEFORE freeze can finish
    sqlx::query(
        "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ('before_freeze_ok', $1, 'ok')",
    )
    .bind(org_f.as_str())
    .execute(active_writer_tx.conn())
    .await
    .map_err(|e| e.to_string())?;
    active_writer_tx.commit().await.map_err(|e| e.to_string())?;

    // Now the freeze transaction unblocks and commits!
    freeze_handle.await.map_err(|e| e.to_string())??;
    assert!(freeze_done_flag.load(std::sync::atomic::Ordering::SeqCst));

    // Any writer attempted AFTER the local fence closed MUST fail with 55000 AXIOMA_PLACEMENT_FENCED!
    let post_freeze_writer = aifina_store_pg::begin_write_tx(&dp_rw, &p_fence).await;
    assert!(
        matches!(post_freeze_writer, Err(PgStoreError::PlacementFenced(_))),
        "writer after local fence freeze must fail with PlacementFenced"
    );

    // Now freeze org_f in CP via CAS (MIGRATING_FENCED) and verify ZERO writes occur
    let next_ep = TenantPodRepo::cas_placement_epoch(
        &cp_pool,
        org_f.as_str(),
        2,
        pod_f,
        pod_f,
        "MIGRATING_FENCED",
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(next_ep, 3);
    router.invalidate(org_f.as_str());

    let fenced_res = router
        .execute_fenced_write(&fence_ctx, &bucket, "", false, |tx| {
            let oid = org_f.to_string();
            Box::pin(async move {
                sqlx::query(
                    "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ('fence_blocked', $1, 'bad')",
                )
                .bind(&oid)
                .execute(tx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                Ok(())
            })
        })
        .await;
    assert!(matches!(fenced_res, Err(PgStoreError::PlacementFenced(_))));

    let blocked_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.dp_rls_probe WHERE id = 'fence_blocked'")
            .fetch_one(&su)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(blocked_count, 0, "fenced route must produce zero writes");

    // Major 1: Restricted persona scope propagation (direction_id + is_sensitive)
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS public.dp_scoped_probe (
             id TEXT COLLATE \"C\" PRIMARY KEY,
             org_id TEXT COLLATE \"C\" NOT NULL,
             direction_id TEXT COLLATE \"C\",
             is_sensitive BOOLEAN NOT NULL DEFAULT FALSE
         );
         CALL axioma.install_paired_force_rls('public', 'dp_scoped_probe', 'org_id', 'direction_id', 'is_sensitive', FALSE, FALSE, FALSE);",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let dir_allowed =
        PrefixedUlid::from_parts("dir", 1_775_100_004_000, 0, 1).map_err(|e| e.to_string())?;
    let dir_hidden =
        PrefixedUlid::from_parts("dir", 1_775_100_004_000, 0, 2).map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.dp_scoped_probe (id, org_id, direction_id, is_sensitive) VALUES
            ('row_ok', $1, $2, FALSE),
            ('row_other_dir', $1, $3, FALSE),
            ('row_sensitive', $1, $2, TRUE)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(ctx_a.org_id.as_str())
    .bind(dir_allowed.as_str())
    .bind(dir_hidden.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let mut restricted_ctx = ctx_a.clone();
    restricted_ctx.visible_direction_ids = dir_allowed.to_string();
    restricted_ctx.read_sensitive = false;
    let restricted_prologue =
        TenantPrologueCtx::from_verified_tenant_ctx(&restricted_ctx, 1, false)
            .map_err(|e| e.to_string())?;
    let mut rtx = aifina_store_pg::begin_read_tx(&dp_rw, &restricted_prologue)
        .await
        .map_err(|e| e.to_string())?;
    let visible_ids: Vec<String> =
        sqlx::query_scalar("SELECT id FROM public.dp_scoped_probe ORDER BY id")
            .fetch_all(rtx.conn())
            .await
            .map_err(|e| e.to_string())?;
    let live_can_sens: bool = sqlx::query_scalar("SELECT axioma.can_read_sensitive()")
        .fetch_one(rtx.conn())
        .await
        .map_err(|e| e.to_string())?;
    let live_scope_all: bool = sqlx::query_scalar("SELECT axioma.scope_all_directions()")
        .fetch_one(rtx.conn())
        .await
        .map_err(|e| e.to_string())?;
    rtx.commit().await.map_err(|e| e.to_string())?;
    assert!(
        !live_can_sens,
        "restricted persona must have read_sensitive=false in SQL"
    );
    assert!(
        !live_scope_all,
        "restricted persona must NOT have visible_direction_ids='*' in SQL"
    );
    assert_eq!(
        visible_ids,
        vec!["row_ok"],
        "restricted persona must see ONLY its permitted non-sensitive direction row"
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sqlx_4423_cancel_race_and_t14_idempotency() -> Result<(), String> {
    let _fn_read_guard = wal_lsn_fn_lock().read().await;
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(&pg).await?;

    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS public.dp_effect_ledger (
             id TEXT COLLATE \"C\" PRIMARY KEY,
             org_id TEXT COLLATE \"C\" NOT NULL,
             amount_minor BIGINT NOT NULL
         );
         CALL axioma.install_paired_force_rls('public', 'dp_effect_ledger', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let ctx = make_ctx(1, 201);
    sqlx::query(
        "INSERT INTO public.core_organization
             (id, created_at, name, country_jurisdiction_id, functional_currency, placement_epoch, write_fence_state)
         VALUES ($1, 1000, 'T14 Org', 'jur_01J00000000000000000000001', 'RUB', 1, 'ACTIVE')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(ctx.org_id.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    // 1. sqlx #4423 cancel-safety probe with max_connections = 1
    let cancel_app_name = "sqlx_4423_cancel_test";
    let pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: format!(
            "{}?application_name={cancel_app_name}",
            pg.dsn("aifina_runtime", "aifina_runtime_dev")
        ),
        profile: PoolProfile::HttpOltp,
        max_connections: 1,
        acquire_timeout_ms: 3_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    // Major 7: Deterministic mid-flight cancellation DURING `pool.begin_with(...)`!
    // Pre-warm the single pooled connection and capture its backend PID.
    let prewarm_pid: i32 = sqlx::raw_sql("SELECT pg_backend_pid()")
        .fetch_one(&pool)
        .await
        .map_err(|e| e.to_string())?
        .get(0);

    let pool_for_cancel = pool.clone();
    let cancel_handle = tokio::spawn(async move {
        // begin_with executes BEGIN followed by pg_sleep(0.5) inside the begin_with future
        // so we can observe it live in pg_stat_activity and abort STRICTLY mid-begin_with,
        // leaving an uncommitted open transaction when the backend finishes pg_sleep(0.5)!
        let _ = pool_for_cancel
            .begin_with("BEGIN; SELECT pg_sleep(0.5)")
            .await;
    });

    // Wait until PG confirms `prewarm_pid` is actively running inside `begin_with`!
    let wait_deadline = Instant::now() + Duration::from_secs(5);
    let mut observed_in_begin_with = false;
    while Instant::now() < wait_deadline {
        let active_in_begin: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE pid = $1 AND state = 'active' AND query LIKE '%pg_sleep(0.5)%'",
        )
        .bind(prewarm_pid)
        .fetch_one(&su)
        .await
        .map_err(|e| e.to_string())?;
        if active_in_begin > 0 {
            observed_in_begin_with = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        observed_in_begin_with,
        "test must prove backend entered `begin_with` before cancelling"
    );

    // Abort task strictly while mid-`begin_with`!
    cancel_handle.abort();
    let join_res = cancel_handle.await;
    assert!(
        matches!(join_res, Err(ref e) if e.is_cancelled()),
        "task must be cancelled mid-`begin_with`"
    );

    // Next borrower on the same max_connections=1 pool MUST receive a clean idle connection
    // (either sqlx rolled back on cancel or before_acquire discarded the dirty backend)!
    let row = sqlx::raw_sql(
        "SELECT pg_backend_pid(), now()::text, statement_timestamp()::text, (now() = statement_timestamp())",
    )
    .fetch_one(&pool)
    .await
    .map_err(|e| e.to_string())?;
    let post_cancel_pid: i32 = row.get(0);
    let eq: bool = row.get(3);
    assert!(
        eq,
        "next borrower after mid-`begin_with` cancellation must see clean idle transaction state"
    );
    let post_cancel_idle_in_tx: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
         WHERE usename = 'aifina_runtime'
           AND (application_name = $1 OR pid IN ($2, $3))
           AND state = 'idle in transaction'",
    )
    .bind(cancel_app_name)
    .bind(prewarm_pid)
    .bind(post_cancel_pid)
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        post_cancel_idle_in_tx, 0,
        "mid-`begin_with` cancellation must leave 0 idle in transaction connections"
    );

    // Also explicitly return a connection with an open transaction (`BEGIN` via raw_sql)
    // to prove `before_acquire` discards dirty connections (new pg_backend_pid!).
    let dirty_pid: i32 = {
        let mut conn = pool.acquire().await.map_err(|e| e.to_string())?;
        let pid: i32 = sqlx::raw_sql("SELECT pg_backend_pid()")
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| e.to_string())?
            .get(0);
        sqlx::raw_sql("BEGIN")
            .execute(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
        // Ensure at least 1ms passes or second statement runs so now() != statement_timestamp()
        let _ = sqlx::raw_sql("SELECT 1")
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
        pid
    };
    let clean_pid: i32 = {
        let mut conn = pool.acquire().await.map_err(|e| e.to_string())?;
        let row = sqlx::raw_sql("SELECT pg_backend_pid(), (now() = statement_timestamp())")
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
        let pid: i32 = row.get(0);
        let is_clean: bool = row.get(1);
        assert!(is_clean, "re-acquired connection must be clean idle");
        pid
    };
    assert_ne!(
        dirty_pid, clean_pid,
        "before_acquire must discard dirty connection and allocate a clean backend"
    );

    let idle_in_tx_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
         WHERE usename = 'aifina_runtime'
           AND (application_name = $1 OR pid IN ($2, $3, $4))
           AND state = 'idle in transaction'",
    )
    .bind(cancel_app_name)
    .bind(prewarm_pid)
    .bind(dirty_pid)
    .bind(clean_pid)
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        idle_in_tx_count, 0,
        "pg_stat_activity must have 0 idle in transaction"
    );

    let next_org_guc: Option<String> = sqlx::query_scalar("SELECT axioma.current_org_id()")
        .fetch_one(&pool)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        next_org_guc, None,
        "next borrower must see clean tenant state"
    );

    // 2. TX1 claim + TX2 cancellation BEFORE commit -> zero effects, zero outbox events
    let pool_tx = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
        profile: PoolProfile::HttpOltp,
        max_connections: 6,
        acquire_timeout_ms: 3_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let prologue =
        TenantPrologueCtx::from_tenant_ctx(&ctx, 1, "*", true, false).map_err(|e| e.to_string())?;

    let idem_cancel = "idem-pg19-cancel-before-commit-01";
    let fp_cancel = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let mut tx1 = aifina_store_pg::begin_write_tx(&pool_tx, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    let claim = claim_idempotency_lease_pg19(
        tx1.conn(),
        ctx.org_id.as_str(),
        "POST /api/v1/ledger/manual-operations",
        idem_cancel,
        fp_cancel,
        1_775_100_000,
        30,
    )
    .await
    .map_err(|e| e.to_string())?;
    tx1.commit().await.map_err(|e| e.to_string())?;

    let IdempotentClaimOutcome::ClaimedFresh { lease_token, .. } = claim else {
        return Err("expected ClaimedFresh".to_owned());
    };

    // Start TX2, write business row + OutboxPort::enqueue_event, then DROP/rollback before commit!
    {
        let uow = PgCommandUnitOfWork::begin_write(&pool_tx, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let outbox = uow.bound_outbox();
        let oid = ctx.org_id.to_string();
        uow.execute_on_tx(|conn| {
            Box::pin(async move {
                sqlx::query(
                    "INSERT INTO public.dp_effect_ledger (id, org_id, amount_minor) VALUES ('eff_cancelled', $1, 500)",
                )
                .bind(&oid)
                .execute(conn)
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))
            })
        })
        .await
        .map_err(|e| e.to_string())?;

        outbox
            .enqueue_event(
                &ctx,
                OutboxEvent {
                    event_id: PrefixedUlid::from_parts("cmd", 1_775_100_000_000, 0, 77)
                        .map_err(|e| e.to_string())?,
                    org_id: ctx.org_id.clone(),
                    topic: "ledger.entry_posted".to_owned(),
                    payload_jcs: r#"{"amount":"500"}"#.to_owned(),
                    occurred_at_utc_ms: 1_775_100_000_000,
                },
            )
            .await
            .map_err(|e| e.to_string())?;

        uow.rollback().await.map_err(|e| e.to_string())?;
    }

    let cancelled_eff: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.dp_effect_ledger WHERE id = 'eff_cancelled'",
    )
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        cancelled_eff, 0,
        "rolled-back TX2 must leave 0 business effects"
    );

    // 3. Complete TX2 atomically (business effect + OutboxPort + receipt) then test retry + mismatch
    let expected_result_jcs = canonicalize_jcs_string(&json!({
        "entryId": "jrn_01J00000000000000000000001",
        "amount": { "currency": "RUB", "minor": "1250050" }
    }))
    .map_err(|e| e.to_string())?;

    {
        let uow = PgCommandUnitOfWork::begin_write(&pool_tx, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let outbox = uow.bound_outbox();
        let oid = ctx.org_id.to_string();
        uow.execute_on_tx(|conn| {
            Box::pin(async move {
                sqlx::query(
                    "INSERT INTO public.dp_effect_ledger (id, org_id, amount_minor) VALUES ('eff_committed_1', $1, 1250050)",
                )
                .bind(&oid)
                .execute(conn)
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))
            })
        })
        .await
        .map_err(|e| e.to_string())?;

        outbox
            .enqueue_event(
                &ctx,
                OutboxEvent {
                    event_id: PrefixedUlid::from_parts("cmd", 1_775_100_000_000, 0, 88)
                        .map_err(|e| e.to_string())?,
                    org_id: ctx.org_id.clone(),
                    topic: "ledger.entry_posted".to_owned(),
                    payload_jcs: expected_result_jcs.clone(),
                    occurred_at_utc_ms: 1_775_100_000_000,
                },
            )
            .await
            .map_err(|e| e.to_string())?;

        let (_receipt_id, _lsn) = uow
            .commit_with_receipt_cas(idem_cancel, &lease_token, 201, &expected_result_jcs)
            .await
            .map_err(|e| e.to_string())?;
    }

    // Simulated response loss after commit + concurrent retries with same fingerprint
    let r_a = {
        let mut tx = aifina_store_pg::begin_write_tx(&pool_tx, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let res = claim_idempotency_lease_pg19(
            tx.conn(),
            ctx.org_id.as_str(),
            "POST /api/v1/ledger/manual-operations",
            idem_cancel,
            fp_cancel,
            1_775_100_005,
            30,
        )
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        res
    };
    match r_a {
        IdempotentClaimOutcome::AlreadyCompleted {
            status_code,
            cached_response_jcs,
            ..
        } => {
            assert_eq!(status_code, 201);
            assert_eq!(cached_response_jcs, expected_result_jcs);
        }
        other => return Err(format!("expected AlreadyCompleted, got {other:?}")),
    }

    // Mutated payload fingerprint -> 409 aifina.idempotency.fingerprint_mismatch
    let mut tx_bad = aifina_store_pg::begin_write_tx(&pool_tx, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    let mismatch = claim_cmd_receipt_pg19(
        tx_bad.conn(),
        &CommandReceiptId::generate().to_string(),
        ctx.org_id.as_str(),
        "POST /api/v1/ledger/manual-operations",
        idem_cancel,
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "lease_ignored",
        1_775_100_050,
    )
    .await;
    assert!(matches!(
        mismatch,
        Err(PgStoreError::IdempotencyPayloadMismatch)
    ));
    if let Err(err) = mismatch {
        let prob = err.to_problem_details();
        assert_eq!(prob.status, 409);
        assert_eq!(prob.code, "aifina.idempotency.fingerprint_mismatch");
    }
    tx_bad.rollback().await.map_err(|e| e.to_string())?;

    // Verify strictly 1 business effect & 1 outbox event exist
    let total_eff: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.dp_effect_ledger WHERE org_id = $1")
            .bind(ctx.org_id.as_str())
            .fetch_one(&su)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(total_eff, 1);

    let total_outbox: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.sys_outbox WHERE org_id = $1")
            .bind(ctx.org_id.as_str())
            .fetch_one(&su)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(total_outbox, 1);

    // 4. Concurrent retries racing on a fresh (org_id, idempotency_key) -> strictly 1 commit & 1 outbox event
    let idem_race = "idem-pg19-concurrent-race-01";
    let fp_race = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
    let race_expected_jcs = canonicalize_jcs_string(&json!({
        "entryId": "jrn_01J00000000000000000000099",
        "amount": { "currency": "RUB", "minor": "770000" }
    }))
    .map_err(|e| e.to_string())?;

    let mut race_futs = Vec::new();
    for worker_idx in 0..5usize {
        let pool_w = pool_tx.clone();
        let prol_w = prologue.clone();
        let ctx_w = ctx.clone();
        let jcs_w = race_expected_jcs.clone();
        race_futs.push(tokio::spawn(async move {
            let mut tx1_w = aifina_store_pg::begin_write_tx(&pool_w, &prol_w)
                .await
                .map_err(|e| e.to_string())?;
            let outcome = claim_idempotency_lease_pg19(
                tx1_w.conn(),
                ctx_w.org_id.as_str(),
                "POST /api/v1/ledger/manual-operations",
                idem_race,
                fp_race,
                1_775_100_100,
                30,
            )
            .await
            .map_err(|e| e.to_string())?;
            tx1_w.commit().await.map_err(|e| e.to_string())?;

            if let IdempotentClaimOutcome::ClaimedFresh { lease_token, .. } = outcome {
                let uow = PgCommandUnitOfWork::begin_write(&pool_w, &prol_w)
                    .await
                    .map_err(|e| e.to_string())?;
                let outbox = uow.bound_outbox();
                let oid = ctx_w.org_id.to_string();
                let eff_id = format!("eff_race_{worker_idx}");
                uow.execute_on_tx(|conn| {
                    Box::pin(async move {
                        sqlx::query(
                            "INSERT INTO public.dp_effect_ledger (id, org_id, amount_minor) VALUES ($1, $2, 770000)",
                        )
                        .bind(&eff_id)
                        .bind(&oid)
                        .execute(conn)
                        .await
                        .map_err(|e| PgStoreError::Backend(e.to_string()))
                    })
                })
                .await
                .map_err(|e| e.to_string())?;
                outbox
                    .enqueue_event(
                        &ctx_w,
                        OutboxEvent {
                            event_id: PrefixedUlid::from_parts(
                                "cmd",
                                1_775_100_100_000,
                                0,
                                100 + worker_idx as u64,
                            )
                            .map_err(|e| e.to_string())?,
                            org_id: ctx_w.org_id.clone(),
                            topic: "ledger.entry_posted".to_owned(),
                            payload_jcs: jcs_w.clone(),
                            occurred_at_utc_ms: 1_775_100_100_000,
                        },
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                let _ = uow
                    .commit_with_receipt_cas(idem_race, &lease_token, 201, &jcs_w)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok::<&'static str, String>("committed")
            } else {
                Ok("suppressed")
            }
        }));
    }

    let mut committed_workers = 0usize;
    for h in race_futs {
        let res = h.await.map_err(|e| e.to_string())??;
        if res == "committed" {
            committed_workers += 1;
        }
    }
    assert_eq!(
        committed_workers, 1,
        "concurrent race on same (org_id, idempotency_key) must elect strictly 1 committer"
    );

    // Retry returns byte-for-byte stored JCS and DB holds strictly 1 race effect & 1 event
    let mut tx_replay = aifina_store_pg::begin_write_tx(&pool_tx, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    let race_replay = claim_idempotency_lease_pg19(
        tx_replay.conn(),
        ctx.org_id.as_str(),
        "POST /api/v1/ledger/manual-operations",
        idem_race,
        fp_race,
        1_775_100_105,
        30,
    )
    .await
    .map_err(|e| e.to_string())?;
    tx_replay.commit().await.map_err(|e| e.to_string())?;
    match race_replay {
        IdempotentClaimOutcome::AlreadyCompleted {
            status_code,
            cached_response_jcs,
            ..
        } => {
            assert_eq!(status_code, 201);
            assert_eq!(cached_response_jcs, race_expected_jcs);
        }
        other => return Err(format!("expected AlreadyCompleted, got {other:?}")),
    }

    let total_eff_after_race: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.dp_effect_ledger WHERE org_id = $1 AND amount_minor = 770000",
    )
    .bind(ctx.org_id.as_str())
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(total_eff_after_race, 1);

    let total_outbox_after_race: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.sys_outbox WHERE org_id = $1")
            .bind(ctx.org_id.as_str())
            .fetch_one(&su)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(total_outbox_after_race, 2);

    Ok(())
}

#[derive(Clone, Copy, Iden)]
enum Wide40Batch {
    Table,
    RowId,
    C01,
    C02,
    C03,
    C04,
    C05,
    C06,
    C07,
    C08,
    C09,
    C10,
    C11,
    C12,
    C13,
    C14,
    C15,
    C16,
    C17,
    C18,
    C19,
    C20,
    C21,
    C22,
    C23,
    C24,
    C25,
    C26,
    C27,
    C28,
    C29,
    C30,
    C31,
    C32,
    C33,
    C34,
    C35,
    C36,
    C37,
    C38,
    C39,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn t07_chunk_batch_2500_rows_40_cols() -> Result<(), String> {
    assert_eq!(t07_safe_chunk_rows(40), 400);
    assert_eq!(t07_safe_chunk_rows(7), 500);

    let pg = shared_pg19()?;
    let su = bootstrap_pg19(&pg).await?;

    // Build 40-column table using sea-query 1.0.2
    let mut create = Table::create();
    create.table(Wide40Batch::Table).if_not_exists().col(
        ColumnDef::new(Wide40Batch::RowId)
            .integer()
            .not_null()
            .primary_key(),
    );
    let cols_39 = [
        Wide40Batch::C01,
        Wide40Batch::C02,
        Wide40Batch::C03,
        Wide40Batch::C04,
        Wide40Batch::C05,
        Wide40Batch::C06,
        Wide40Batch::C07,
        Wide40Batch::C08,
        Wide40Batch::C09,
        Wide40Batch::C10,
        Wide40Batch::C11,
        Wide40Batch::C12,
        Wide40Batch::C13,
        Wide40Batch::C14,
        Wide40Batch::C15,
        Wide40Batch::C16,
        Wide40Batch::C17,
        Wide40Batch::C18,
        Wide40Batch::C19,
        Wide40Batch::C20,
        Wide40Batch::C21,
        Wide40Batch::C22,
        Wide40Batch::C23,
        Wide40Batch::C24,
        Wide40Batch::C25,
        Wide40Batch::C26,
        Wide40Batch::C27,
        Wide40Batch::C28,
        Wide40Batch::C29,
        Wide40Batch::C30,
        Wide40Batch::C31,
        Wide40Batch::C32,
        Wide40Batch::C33,
        Wide40Batch::C34,
        Wide40Batch::C35,
        Wide40Batch::C36,
        Wide40Batch::C37,
        Wide40Batch::C38,
        Wide40Batch::C39,
    ];
    for c in &cols_39 {
        create.col(ColumnDef::new(*c).big_integer().not_null());
    }
    let ddl_sql = create.to_string(PostgresQueryBuilder);
    sqlx::raw_sql(AssertSqlSafe(ddl_sql))
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("GRANT SELECT, INSERT ON public.wide40_batch TO axioma_app")
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;

    let worker_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_worker", "aifina_worker_dev"),
        profile: PoolProfile::BackgroundWorker,
        max_connections: 4,
        acquire_timeout_ms: 3_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    // 2500 rows x 40 cols -> chunk size 400 -> 7 chunks (16_000 params max per batch)
    let chunk_size = t07_safe_chunk_rows(40);
    let mut tx = worker_pool.begin().await.map_err(|e| e.to_string())?;
    let mut chunk_count = 0usize;
    let all_ids: Vec<i32> = (0..2_500).collect();

    for chunk in all_ids.chunks(chunk_size) {
        let mut ins = Query::insert();
        let mut all_cols = vec![Wide40Batch::RowId];
        all_cols.extend_from_slice(&cols_39);
        ins.into_table(Wide40Batch::Table).columns(all_cols);
        for &id in chunk {
            let mut vals: Vec<sea_query::SimpleExpr> = vec![id.into()];
            for i in 0..39 {
                vals.push(i64::from(id + i).into());
            }
            ins.values_panic(vals);
        }
        let (sql, values) = ins.build_sqlx(PostgresQueryBuilder);
        sqlx::query_with(AssertSqlSafe(sql), values)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        chunk_count += 1;
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    assert_eq!(chunk_count, 7);

    let inserted: i64 = sqlx::query_scalar("SELECT count(*) FROM public.wide40_batch")
        .fetch_one(&worker_pool)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(inserted, 2_500);

    // Also test batch_insert_outbox_chunked & list_pending_outbox_dynamic
    let ctx = make_ctx(1, 301);
    sqlx::query(
        "INSERT INTO public.core_organization
             (id, created_at, name, country_jurisdiction_id, functional_currency, placement_epoch, write_fence_state)
         VALUES ($1, 1000, 'Batch Org', 'jur_01J00000000000000000000001', 'RUB', 1, 'ACTIVE')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(ctx.org_id.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    // Major 6: batch_insert_outbox_chunked MUST reject OLTP `aifina_runtime` connections!
    let rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
        profile: PoolProfile::HttpOltp,
        max_connections: 2,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    // Major 12: Generate 550 events via real `CommandReceiptId::generate()` in a tight loop
    // (same millisecond!) and verify keyset cursor pagination never skips a single event!
    let events: Vec<OutboxEvent> = (0..550)
        .map(|i| OutboxEvent {
            event_id: CommandReceiptId::generate().into(),
            org_id: ctx.org_id.clone(),
            topic: "batch.sync".to_owned(),
            payload_jcs: format!(r#"{{"seq":{i}}}"#),
            occurred_at_utc_ms: 1_775_100_000_000,
        })
        .collect();
    for pair in events.windows(2) {
        assert!(
            pair[1].event_id.as_str() > pair[0].event_id.as_str(),
            "generated outbox event_ids must be strictly monotonic"
        );
    }

    let prologue =
        TenantPrologueCtx::from_verified_tenant_ctx(&ctx, 1, false).map_err(|e| e.to_string())?;
    let mut rt_tx = aifina_store_pg::begin_write_tx(&rt_pool, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    let oltp_batch_err = batch_insert_outbox_chunked(rt_tx.conn(), &events[..1]).await;
    let _ = rt_tx.rollback().await;
    assert!(
        matches!(oltp_batch_err, Err(PgStoreError::InvalidPoolRole(_))),
        "batch_insert_outbox_chunked MUST reject aifina_runtime OLTP connection"
    );

    // Execute via isolated typed WorkerPool (`aifina_worker`)
    let typed_worker = DataPlanePoolFactory::connect_worker(
        &pg.dsn("aifina_worker", "aifina_worker_dev"),
        4,
        3_000,
    )
    .await
    .map_err(|e| e.to_string())?;
    let outbox_chunks = batch_insert_outbox_chunked_on_worker(&typed_worker, &prologue, &events)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(outbox_chunks, 2);

    // Keyset-paginate ALL 550 events via `after_event_id` cursor and assert 0 skipped events!
    // Poll with fresh read snapshots in case another parallel test briefly holds an older xid.
    let mut collected_ids = Vec::new();
    let mut cursor: Option<String> = None;
    let poll_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let mut rtx = aifina_store_pg::begin_read_tx(&worker_pool, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let page = list_pending_outbox_dynamic(
            rtx.conn(),
            ctx.org_id.as_str(),
            Some("batch.sync"),
            cursor.as_deref(),
            100,
        )
        .await
        .map_err(|e| e.to_string())?;
        rtx.commit().await.map_err(|e| e.to_string())?;
        if page.is_empty() {
            if collected_ids.len() >= events.len() || Instant::now() >= poll_deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            continue;
        }
        cursor = page.last().map(|(id, _)| id.clone());
        collected_ids.extend(page.into_iter().map(|(id, _)| id));
    }
    let expected_ids: Vec<String> = events
        .iter()
        .map(|e| e.event_id.as_str().to_owned())
        .collect();
    assert_eq!(
        collected_ids, expected_ids,
        "keyset cursor pagination must deliver every monotonic event in exact order with 0 skips"
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repack_concurrently_verified_child_partition_only() -> Result<(), String> {
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(&pg).await?;

    // Create partitioned table owned by aifina_owner with a verified child partition,
    // plus a plain table AND a legacy INHERITS child (non-partition!) to verify Major 11.
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS public.dp_partitioned_lines (
             id BIGINT NOT NULL,
             org_id TEXT COLLATE \"C\" NOT NULL,
             PRIMARY KEY (org_id, id)
         ) PARTITION BY RANGE (id);
         ALTER TABLE public.dp_partitioned_lines OWNER TO aifina_owner;
         CREATE TABLE IF NOT EXISTS public.dp_partitioned_lines_p1
             PARTITION OF public.dp_partitioned_lines FOR VALUES FROM (0) TO (10000);
         ALTER TABLE public.dp_partitioned_lines_p1 OWNER TO aifina_owner;
         CREATE TABLE IF NOT EXISTS public.dp_plain_table (
             id BIGINT PRIMARY KEY
         );
         ALTER TABLE public.dp_plain_table OWNER TO aifina_owner;
         CREATE TABLE IF NOT EXISTS public.dp_legacy_inherits_child () INHERITS (public.dp_plain_table);
         ALTER TABLE public.dp_legacy_inherits_child OWNER TO aifina_owner;",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    // Major 11: connect_direct_migrator MUST reject :6432, :6433, :5433, keyword port=6432, and wrong roles!
    for bad_dsn in [
        "postgres://aifina_migrator:aifina_migrator_dev@127.0.0.1:6432/aifina_pod_0001",
        "postgres://aifina_migrator:aifina_migrator_dev@127.0.0.1:6433/aifina_pod_0001",
        "postgres://aifina_migrator:aifina_migrator_dev@127.0.0.1:5433/aifina_pod_0001",
        "host=127.0.0.1 port=6432 user=aifina_migrator password=aifina_migrator_dev dbname=aifina_pod_0001",
        "postgres://aifina_runtime:aifina_runtime_dev@127.0.0.1:5432/aifina_pod_0001",
    ] {
        let res = Pg19PodMaintenanceCoordinator::connect_direct_migrator(bad_dsn, 2).await;
        assert!(
            matches!(res, Err(PgStoreError::MaintenanceRejected(_))),
            "connect_direct_migrator must reject `{bad_dsn}`"
        );
    }

    let mig_pool = Pg19PodMaintenanceCoordinator::connect_direct_migrator_on_port(
        &pg.dsn("aifina_migrator", "aifina_migrator_dev"),
        pg.port,
        2,
    )
    .await
    .map_err(|e| e.to_string())?;

    // Reject partitioned parent
    let parent_res = Pg19PodMaintenanceCoordinator::repack_child_partition_concurrently(
        &mig_pool,
        "public",
        "dp_partitioned_lines",
    )
    .await;
    assert!(matches!(
        parent_res,
        Err(PgStoreError::MaintenanceRejected(_))
    ));

    // Reject non-child standalone table
    let plain_res = Pg19PodMaintenanceCoordinator::repack_child_partition_concurrently(
        &mig_pool,
        "public",
        "dp_plain_table",
    )
    .await;
    assert!(matches!(
        plain_res,
        Err(PgStoreError::MaintenanceRejected(_))
    ));

    // Major 11: Reject legacy INHERITS child table (has pg_inherits parent, but relispartition = false!)
    let legacy_res = Pg19PodMaintenanceCoordinator::repack_child_partition_concurrently(
        &mig_pool,
        "public",
        "dp_legacy_inherits_child",
    )
    .await;
    assert!(
        matches!(legacy_res, Err(PgStoreError::MaintenanceRejected(_))),
        "REPACK (CONCURRENTLY) must reject legacy INHERITS child outside declarative partitioning"
    );

    // Succeed on verified declarative child partition over direct PG as aifina_migrator
    let outcome = Pg19PodMaintenanceCoordinator::repack_child_partition_concurrently(
        &mig_pool,
        "public",
        "dp_partitioned_lines_p1",
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(outcome.executed_as_role, "aifina_migrator");
    assert_eq!(outcome.parent_table_name, "dp_partitioned_lines");

    Ok(())
}

#[test]
fn affinity_allocator_enforces_dedicated_isolation_and_partner_two_pod_cap() -> Result<(), String> {
    let make_pod = |id: &str, tier: PodTierKind, active: i32, cap: i32| PodCatalogEntry {
        pod_id: id.to_owned(),
        tier_kind: tier,
        region_code: "ru-msk".to_owned(),
        odyssey_rw_endpoint: "postgres://aifina_runtime:pw@127.0.0.1:6432/db".to_owned(),
        odyssey_ro_endpoint: "postgres://aifina_runtime:pw@127.0.0.1:6432/db_ro".to_owned(),
        direct_pg_migrator_dsn_ref: "vault://mig".to_owned(),
        capacity_max_orgs: cap,
        active_orgs_count: active,
        approx_journal_lines: 0,
        status: PodStatus::OnlineAccepting,
    };

    // Major 3a: Two new PRO accounts without holding_affinity_hex MUST NOT share a Dedicated DB!
    let mut pods = vec![
        make_pod("aifina_acc_pool_01", PodTierKind::DedicatedDb, 0, 100),
        make_pod("aifina_acc_pool_02", PodTierKind::DedicatedDb, 0, 100),
    ];
    let pro_req_1 = PlacementAllocationRequest {
        org_id: OrgId::from_parts(1_775_100_005_000, 0, 1).to_string(),
        tenant_account_id: TenantId::from_parts(1_775_100_005_000, 0, 1).to_string(),
        tier_plan: TierPlan::Pro,
        holding_affinity_hex: None,
        partner_firm_id: None,
        partner_affinity_bucket: None,
        existing_holding_pod_id: None,
        existing_partner_pod_ids: Vec::new(),
    };
    let d1 = AffinityAllocator::plan_placement(&pro_req_1, &pods).map_err(|e| e.to_string())?;
    // Mark chosen pod as occupied (active_orgs_count = 1)
    for p in &mut pods {
        if p.pod_id == d1.pod_id {
            p.active_orgs_count = 1;
        }
    }
    let pro_req_2 = PlacementAllocationRequest {
        org_id: OrgId::from_parts(1_775_100_005_000, 0, 2).to_string(),
        tenant_account_id: TenantId::from_parts(1_775_100_005_000, 0, 2).to_string(),
        tier_plan: TierPlan::Pro,
        holding_affinity_hex: None,
        partner_firm_id: None,
        partner_affinity_bucket: None,
        existing_holding_pod_id: None,
        existing_partner_pod_ids: Vec::new(),
    };
    let d2 = AffinityAllocator::plan_placement(&pro_req_2, &pods).map_err(|e| e.to_string())?;
    assert_ne!(
        d1.pod_id, d2.pod_id,
        "two distinct PRO accounts without affinity hex must NEVER share a Dedicated DB"
    );
    // Mark second pod occupied -> a 3rd PRO account with no empty DedicatedDb MUST fail closed!
    for p in &mut pods {
        if p.pod_id == d2.pod_id {
            p.active_orgs_count = 1;
        }
    }
    let pro_req_3 = PlacementAllocationRequest {
        org_id: OrgId::from_parts(1_775_100_005_000, 0, 3).to_string(),
        tenant_account_id: TenantId::from_parts(1_775_100_005_000, 0, 3).to_string(),
        tier_plan: TierPlan::Pro,
        holding_affinity_hex: None,
        partner_firm_id: None,
        partner_affinity_bucket: None,
        existing_holding_pod_id: None,
        existing_partner_pod_ids: Vec::new(),
    };
    assert!(
        AffinityAllocator::plan_placement(&pro_req_3, &pods).is_err(),
        "3rd PRO account must fail closed rather than reusing an occupied Dedicated DB"
    );

    // Major 3b: A partner whose 2 existing SHARED_PODs are full MUST NOT receive a 3rd pod!
    let shared_pods = vec![
        make_pod("aifina_pod_0001", PodTierKind::SharedPod, 4_000, 4_000),
        make_pod("aifina_pod_0002", PodTierKind::SharedPod, 4_000, 4_000),
        make_pod("aifina_pod_0003", PodTierKind::SharedPod, 0, 4_000),
    ];
    let partner_req_full = PlacementAllocationRequest {
        org_id: OrgId::from_parts(1_775_100_006_000, 0, 1).to_string(),
        tenant_account_id: TenantId::from_parts(1_775_100_006_000, 0, 1).to_string(),
        tier_plan: TierPlan::Standard,
        holding_affinity_hex: None,
        partner_firm_id: Some("prt_01J00000000000000000000001".to_owned()),
        partner_affinity_bucket: Some(7),
        existing_holding_pod_id: None,
        existing_partner_pod_ids: vec!["aifina_pod_0001".to_owned(), "aifina_pod_0002".to_owned()],
    };
    assert!(
        AffinityAllocator::plan_placement(&partner_req_full, &shared_pods).is_err(),
        "partner with 2 full existing shared pods must fail closed rather than receiving a 3rd pod"
    );

    // With only 1 full existing shared pod, expanding to a 2nd shared pod IS allowed!
    let partner_req_one = PlacementAllocationRequest {
        existing_partner_pod_ids: vec!["aifina_pod_0001".to_owned()],
        ..partner_req_full
    };
    let expanded = AffinityAllocator::plan_placement(&partner_req_one, &shared_pods)
        .map_err(|e| e.to_string())?;
    assert_eq!(expanded.pod_id, "aifina_pod_0003");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m3_stale_partner_hint_cannot_defeat_two_pod_cap() -> Result<(), String> {
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(&pg).await?;
    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_cp_runtime", "aifina_cp_runtime_dev"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 4,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let firm_id = PrefixedUlid::from_parts("prt", 1_775_100_020_000, 0, 1)
        .map_err(|e| e.to_string())?
        .to_string();
    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_firm
             (id, owner_identity_id, slug, brand_name, affinity_bucket, staff_epoch, status)
         VALUES ($1, 'usr_01J00000000000000000000001', 'slug-m3-stale-hint', 'M3 Firm', 9, 1, 'ACTIVE')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(&firm_id)
    .execute(&cp_pool)
    .await
    .map_err(|e| e.to_string())?;

    let p1 = "aifina_pod_m3_full_01";
    let p2 = "aifina_pod_m3_full_02";
    let p3 = "aifina_pod_m3_open_03";
    for (pid, active) in [(p1, 4_000i32), (p2, 4_000i32), (p3, 0i32)] {
        TenantPodRepo::upsert_pod(
            &cp_pool,
            &PodCatalogEntry {
                pod_id: pid.to_owned(),
                tier_kind: PodTierKind::SharedPod,
                region_code: "ru-msk".to_owned(),
                odyssey_rw_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
                odyssey_ro_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
                direct_pg_migrator_dsn_ref: "vault://direct".to_owned(),
                capacity_max_orgs: 4_000,
                active_orgs_count: active,
                approx_journal_lines: 0,
                status: PodStatus::OnlineAccepting,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    }

    // Seed 2 active client orgs for this partner on BOTH full pods (p1 and p2)
    for (seq, pod_id) in [(1u64, p1), (2u64, p2)] {
        let ten = TenantId::from_parts(1_775_100_020_000, 0, seq).to_string();
        let org = OrgId::from_parts(1_775_100_020_000, 0, seq).to_string();
        let grant = PrefixedUlid::from_parts("grn", 1_775_100_020_000, 0, seq)
            .map_err(|e| e.to_string())?
            .to_string();
        TenantPodRepo::upsert_tenant_account(
            &cp_pool,
            &TenantAccountRecord {
                id: ten.clone(),
                owner_identity_id: "usr_01J00000000000000000000001".to_owned(),
                external_flex_account_uuid: None,
                display_name: format!("M3 Client {seq}"),
                tier_plan: "STANDARD".to_owned(),
                holding_affinity_hex: None,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO aifina_cp.cp_tenant_placement
                 (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, placement_epoch, freeze_state)
             VALUES ($1, $2, $3, $3, 9, 1, 'ACTIVE')
             ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(&org)
        .bind(&ten)
        .bind(pod_id)
        .execute(&cp_pool)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO aifina_cp.cp_partner_client_grant
                 (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode, status)
             VALUES ($1, $2, $3, $4, 'COLLABORATIVE', 'direct', 'ACTIVE')
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(&grant)
        .bind(&firm_id)
        .bind(&ten)
        .bind(&org)
        .execute(&cp_pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    // Now request allocation for a 3rd org of the same partner passing a STALE hint
    // naming ONLY ONE of the two full pods (`vec![p1]`) while `p3` has open capacity!
    let ten3 = TenantId::from_parts(1_775_100_020_000, 0, 3).to_string();
    let org3 = OrgId::from_parts(1_775_100_020_000, 0, 3).to_string();
    TenantPodRepo::upsert_tenant_account(
        &cp_pool,
        &TenantAccountRecord {
            id: ten3.clone(),
            owner_identity_id: "usr_01J00000000000000000000001".to_owned(),
            external_flex_account_uuid: None,
            display_name: "M3 Client 3".to_owned(),
            tier_plan: "STANDARD".to_owned(),
            holding_affinity_hex: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    let res = allocate_and_persist_placement(
        &cp_pool,
        &PlacementAllocationRequest {
            org_id: org3.clone(),
            tenant_account_id: ten3,
            tier_plan: TierPlan::Standard,
            holding_affinity_hex: None,
            partner_firm_id: Some(firm_id),
            partner_affinity_bucket: Some(9),
            existing_holding_pod_id: None,
            existing_partner_pod_ids: vec![p1.to_owned()],
        },
    )
    .await;
    assert!(
        res.is_err(),
        "stale 1-pod partner hint MUST NOT defeat the authoritative 2-pod cap in allocate_and_persist_placement"
    );

    let p3_count: i32 = sqlx::query_scalar(
        "SELECT active_orgs_count FROM aifina_cp.cp_pod_catalog WHERE pod_id = $1",
    )
    .bind(p3)
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(p3_count, 0, "third pod must remain untouched (0 reserved)");

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m12_outbox_concurrent_late_commit_never_skipped() -> Result<(), String> {
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(&pg).await?;
    let rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
        profile: PoolProfile::HttpOltp,
        max_connections: 8,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ctx = make_ctx(1, 305);
    sqlx::query(
        "INSERT INTO public.core_organization
             (id, created_at, name, country_jurisdiction_id, functional_currency, placement_epoch, write_fence_state)
         VALUES ($1, 1000, 'Outbox M12 Org', 'jur_01J00000000000000000000001', 'RUB', 1, 'ACTIVE')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(ctx.org_id.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let prologue =
        TenantPrologueCtx::from_verified_tenant_ctx(&ctx, 1, false).map_err(|e| e.to_string())?;

    // Case A: Tx1 acquires smaller event_id + smaller tx_xid, stays open while Tx2 acquires
    // larger event_id + larger tx_xid and commits FIRST. Reader MUST hold back Tx2 until Tx1
    // finishes, then deliver BOTH with 0 skips!
    let ev_1 = OutboxEvent {
        event_id: CommandReceiptId::generate().into(),
        org_id: ctx.org_id.clone(),
        topic: "m12.case_a".to_owned(),
        payload_jcs: r#"{"seq":1}"#.to_owned(),
        occurred_at_utc_ms: 1_775_100_000_001,
    };
    let ev_2 = OutboxEvent {
        event_id: CommandReceiptId::generate().into(),
        org_id: ctx.org_id.clone(),
        topic: "m12.case_a".to_owned(),
        payload_jcs: r#"{"seq":2}"#.to_owned(),
        occurred_at_utc_ms: 1_775_100_000_002,
    };
    assert!(ev_1.event_id.as_str() < ev_2.event_id.as_str());

    let mut tx1 = aifina_store_pg::begin_write_tx(&rt_pool, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    enqueue_outbox_event_on_conn(tx1.conn(), &ev_1)
        .await
        .map_err(|e| e.to_string())?;

    let mut tx2 = aifina_store_pg::begin_write_tx(&rt_pool, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    enqueue_outbox_event_on_conn(tx2.conn(), &ev_2)
        .await
        .map_err(|e| e.to_string())?;
    tx2.commit().await.map_err(|e| e.to_string())?;

    // While tx1 is still open, tx2's row MUST NOT be returned (prevents advancing cursor past tx1!)
    {
        let mut rtx = aifina_store_pg::begin_read_tx(&rt_pool, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let mid_page = list_pending_outbox_dynamic(
            rtx.conn(),
            ctx.org_id.as_str(),
            Some("m12.case_a"),
            None,
            100,
        )
        .await
        .map_err(|e| e.to_string())?;
        rtx.commit().await.map_err(|e| e.to_string())?;
        assert!(
            mid_page.is_empty(),
            "tx2 MUST be held back while earlier tx1 is still uncommitted (got {mid_page:?})"
        );
    }

    // Now commit tx1 -> both ev_1 and ev_2 become visible together in strict order!
    tx1.commit().await.map_err(|e| e.to_string())?;
    let mut case_a_ids = Vec::new();
    let deadline_a = Instant::now() + Duration::from_secs(5);
    while case_a_ids.len() < 2 && Instant::now() < deadline_a {
        let mut rtx = aifina_store_pg::begin_read_tx(&rt_pool, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let page = list_pending_outbox_dynamic(
            rtx.conn(),
            ctx.org_id.as_str(),
            Some("m12.case_a"),
            None,
            100,
        )
        .await
        .map_err(|e| e.to_string())?;
        rtx.commit().await.map_err(|e| e.to_string())?;
        if !page.is_empty() {
            case_a_ids = page.into_iter().map(|(id, _)| id).collect();
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        case_a_ids,
        vec![
            ev_1.event_id.as_str().to_owned(),
            ev_2.event_id.as_str().to_owned()
        ],
        "both concurrent events must be delivered in exact xid order with 0 skips"
    );

    // Case B: Cross-process out-of-order ID allocation: Process 1 allocates SMALLER event_id
    // BEFORE Process 2 allocates LARGER event_id; Process 2 inserts & commits FIRST and reader
    // advances cursor past Process 2's event; THEN Process 1 inserts & commits its smaller ID.
    // Because cursor orders by `(tx_xid, event_id)`, Process 1's late event MUST STILL BE DELIVERED!
    let ev_small_late = OutboxEvent {
        event_id: CommandReceiptId::generate().into(),
        org_id: ctx.org_id.clone(),
        topic: "m12.case_b".to_owned(),
        payload_jcs: r#"{"who":"late_small_id"}"#.to_owned(),
        occurred_at_utc_ms: 1_775_100_000_010,
    };
    let ev_large_early = OutboxEvent {
        event_id: CommandReceiptId::generate().into(),
        org_id: ctx.org_id.clone(),
        topic: "m12.case_b".to_owned(),
        payload_jcs: r#"{"who":"early_large_id"}"#.to_owned(),
        occurred_at_utc_ms: 1_775_100_000_011,
    };
    assert!(ev_small_late.event_id.as_str() < ev_large_early.event_id.as_str());

    // Process 2 inserts & commits ev_large_early FIRST
    let mut tx_b2 = aifina_store_pg::begin_write_tx(&rt_pool, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    enqueue_outbox_event_on_conn(tx_b2.conn(), &ev_large_early)
        .await
        .map_err(|e| e.to_string())?;
    tx_b2.commit().await.map_err(|e| e.to_string())?;

    // Reader polls and advances cursor past ev_large_early
    let mut first_cursor: Option<OutboxCursor> = None;
    let deadline_b1 = Instant::now() + Duration::from_secs(5);
    while first_cursor.is_none() && Instant::now() < deadline_b1 {
        let mut rtx = aifina_store_pg::begin_read_tx(&rt_pool, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let (page, cur) = list_pending_outbox_with_cursor(
            rtx.conn(),
            ctx.org_id.as_str(),
            Some("m12.case_b"),
            None,
            100,
        )
        .await
        .map_err(|e| e.to_string())?;
        rtx.commit().await.map_err(|e| e.to_string())?;
        if !page.is_empty() {
            assert_eq!(page.len(), 1);
            assert_eq!(page[0].0, ev_large_early.event_id.as_str());
            first_cursor = cur;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let cursor_after_large = first_cursor.ok_or("expected ev_large_early to be polled")?;

    // NOW Process 1 inserts & commits its SMALLER event_id (`ev_small_late < ev_large_early`)
    let mut tx_b1 = aifina_store_pg::begin_write_tx(&rt_pool, &prologue)
        .await
        .map_err(|e| e.to_string())?;
    enqueue_outbox_event_on_conn(tx_b1.conn(), &ev_small_late)
        .await
        .map_err(|e| e.to_string())?;
    tx_b1.commit().await.map_err(|e| e.to_string())?;

    // Polling with BOTH typed cursor AND plain `after_event_id = Some(ev_large_early)` MUST
    // deliver `ev_small_late` (0 skips!)
    let mut delivered_typed = Vec::new();
    let mut delivered_plain = Vec::new();
    let deadline_b2 = Instant::now() + Duration::from_secs(5);
    while (delivered_typed.is_empty() || delivered_plain.is_empty()) && Instant::now() < deadline_b2
    {
        let mut rtx = aifina_store_pg::begin_read_tx(&rt_pool, &prologue)
            .await
            .map_err(|e| e.to_string())?;
        let (p_typed, _) = list_pending_outbox_with_cursor(
            rtx.conn(),
            ctx.org_id.as_str(),
            Some("m12.case_b"),
            Some(&cursor_after_large),
            100,
        )
        .await
        .map_err(|e| e.to_string())?;
        let p_plain = list_pending_outbox_dynamic(
            rtx.conn(),
            ctx.org_id.as_str(),
            Some("m12.case_b"),
            Some(ev_large_early.event_id.as_str()),
            100,
        )
        .await
        .map_err(|e| e.to_string())?;
        rtx.commit().await.map_err(|e| e.to_string())?;
        if !p_typed.is_empty() && !p_plain.is_empty() {
            delivered_typed = p_typed;
            delivered_plain = p_plain;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(delivered_typed.len(), 1);
    assert_eq!(delivered_typed[0].0, ev_small_late.event_id.as_str());
    assert_eq!(delivered_plain.len(), 1);
    assert_eq!(delivered_plain[0].0, ev_small_late.event_id.as_str());

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pg_file_custody_shared_worm_range_and_rls_isolation() -> Result<(), String> {
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(&pg).await?;
    let rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
        profile: PoolProfile::HttpOltp,
        max_connections: 4,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ctx_a = make_ctx(1, 306);
    let ctx_b = make_ctx(1, 307);
    for oid in [ctx_a.org_id.as_str(), ctx_b.org_id.as_str()] {
        sqlx::query(
            "INSERT INTO public.core_organization
                 (id, created_at, name, country_jurisdiction_id, functional_currency, placement_epoch, write_fence_state)
             VALUES ($1, 1000, 'Custody Org', 'jur_01J00000000000000000000001', 'RUB', 1, 'ACTIVE')
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(oid)
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    }

    let make_custody = || {
        let router = Arc::new(PlacementRouter::new_empty());
        for oid in [ctx_a.org_id.as_str(), ctx_b.org_id.as_str()] {
            router.seed_l1_route(PodRoute {
                org_id: oid.to_owned(),
                pod_id: "pod_custody_test".to_owned(),
                tier_kind: PodTierKind::SharedPod,
                db_name: pg.db_name.clone(),
                placement_epoch: 1,
                freeze_state: PlacementFreezeState::Active,
                rw_pool: rt_pool.clone(),
                ro_pool: rt_pool.clone(),
            });
        }
        PgFileCustody::new(router, Arc::new(PerOrgTokenBucket::new()))
    };

    // Peer 1 stores blob; brand-new Peer 2 (zero shared memory) reads full + byte range!
    let peer1 = make_custody();
    let peer2 = make_custody();
    let payload = b"AIFINA_SHARED_CUSTODY_BYTES_0123456789ABCDEF";
    let put = peer1
        .put_immutable_blob(
            &ctx_a.org_id,
            payload,
            "application/octet-stream",
            "idem-c1",
        )
        .await
        .map_err(|p| p.detail)?;
    assert!(!put.deduplicated);

    let full = peer2
        .get_blob_stream(&ctx_a.org_id, &put.blob_ref, None, None)
        .await
        .map_err(|p| p.detail)?;
    assert_eq!(full.as_slice(), payload);

    let slice = peer2
        .get_blob_stream(&ctx_a.org_id, &put.blob_ref, Some(7), Some(20))
        .await
        .map_err(|p| p.detail)?;
    assert_eq!(slice.as_slice(), &payload[7..=20]);

    // Cross-org RLS isolation: Org B MUST NOT read Org A's blob!
    let cross_org = peer2
        .get_blob_stream(&ctx_b.org_id, &put.blob_ref, None, None)
        .await;
    assert!(
        cross_org.is_err(),
        "Org B must not access Org A custody blob"
    );

    // Integrity + 402-FZ Legal Hold (423 Locked on delete)
    let verdict = peer2
        .verify_custody_integrity(&ctx_a.org_id, &put.blob_ref)
        .await
        .map_err(|p| p.detail)?;
    assert!(verdict.intact);

    let hold = peer2
        .apply_retention_hold(
            &ctx_a.org_id,
            &put.blob_ref,
            CustodyHoldMode::LegalHold,
            2_000_000_000,
        )
        .await
        .map_err(|p| p.detail)?;
    assert!(hold.locked_http_423);

    let del_err = peer2.delete_blob(&ctx_a.org_id, &put.blob_ref).await;
    match del_err {
        Err(prob) => assert_eq!(prob.code, "aifina.archive.legal_hold_locked"),
        Ok(()) => return Err("delete_blob under LegalHold must fail with 423".to_owned()),
    }

    Ok(())
}
