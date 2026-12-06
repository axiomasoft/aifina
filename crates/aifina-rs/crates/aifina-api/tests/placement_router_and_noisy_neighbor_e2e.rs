//! Live HTTP/Axum + PostgreSQL 19 Primary/Standby E2E tests for P2.1:
//! 1. Fail-closed `ApiState::new_production_pg` and `PgServerConfig::from_env` checks.
//! 2. Preserved 9-barrier order with `PlacementRouter` wired (Barrier 6 replay before Barrier 7 KillSwitch).
//! 3. Live HTTP Noisy Neighbor Shield: `20` slow `Org_A` requests peak at `4` active transactions,
//!    excess rejected within `<= 1500 ms` with `429 aifina.infra.rate_limited` + `Retry-After: 1`
//!    and valid RFC 8785 JCS, while `Org_B` returns in `< 30 ms`.
//! 4. Override headers (`X-Org-Concurrency-Limit`, `X-Org-Wait-Timeout-Ms`, `X-Rate-Limit-Override`)
//!    rejected fail-closed (`400`), plus `PrefixedUlid` binary UUIDv7 rejection.
//! 5. Live PG 19 Primary + Streaming Standby (`aifina_replicator` + `pg_basebackup`):
//!    - Post-commit WAL LSN propagated on write (`X-Wal-Lsn`)
//!    - Read with `X-Min-Wal-Lsn` executes top-level `WAIT FOR LSN` (`standby_replay`) -> `standby_replica`
//!    - Pausing standby WAL replay forces `500 ms` timeout and transparent `primary_fallback` (`0` stale reads).

use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::Command;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use aifina_api::{
    ApiConfig, ApiState, BearerSession, KillSwitchSnapshot, PgServerConfig, build_router,
};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PrefixedUlid, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{CommandBus, OutboxEvent, SemanticQuery};
use aifina_store_pg::control_plane::{
    PodCatalogEntry, PodStatus, PodTierKind, TenantAccountRecord, TenantPodRepo,
    apply_control_plane_migrations,
};
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, DataPlanePoolFactory, HARD_MAX_CONCURRENT_OLTP_PER_ORG,
    PerOrgTokenBucket, PgCommandBus, PgSemanticQuery, PlacementFreezeState, PlacementRouter,
    PodRoute, PoolFactoryConfig, PoolProfile, TenantPrologueCtx,
    batch_insert_outbox_chunked_on_worker,
};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool};
use tokio::net::{TcpListener as TokioTcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

const PG19_BOOTSTRAP_SQL: &str = include_str!(
    "../../../../../plan/examples/migrations/0001_pg19_roles_gucs_and_paired_rls_helpers.sql"
);
const ODYSSEY_CONF: &str = include_str!("../../../../../infra/odyssey/odyssey.conf");
const COMPOSE_YML: &str = include_str!("../../../../../infra/pg19/docker-compose.tiered-pg19.yml");

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../.."))
}

struct Pg19PrimaryStandbyDocker {
    network_name: String,
    primary_container: String,
    standby_container: String,
    primary_port: u16,
    standby_port: u16,
    db_name: String,
    super_pw: String,
}

impl Pg19PrimaryStandbyDocker {
    fn primary_dsn(&self, user: &str, pw: &str) -> String {
        format!(
            "postgres://{user}:{pw}@127.0.0.1:{}/{}",
            self.primary_port, self.db_name
        )
    }

    fn standby_dsn(&self, user: &str, pw: &str) -> String {
        format!(
            "postgres://{user}:{pw}@127.0.0.1:{}/{}",
            self.standby_port, self.db_name
        )
    }
}

impl Drop for Pg19PrimaryStandbyDocker {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.standby_container, &self.primary_container])
            .output();
        let _ = Command::new("docker")
            .args(["network", "rm", &self.network_name])
            .output();
    }
}

fn free_tcp_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    drop(listener);
    Ok(port)
}

fn wait_docker_pg_ready(
    container: &str,
    port: u16,
    db: &str,
    super_pw: &str,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            let ok = Command::new("docker")
                .args([
                    "exec",
                    "-e",
                    &format!("PGPASSWORD={super_pw}"),
                    container,
                    "psql",
                    "-h",
                    "127.0.0.1",
                    "-p",
                    "5432",
                    "-U",
                    "postgres",
                    "-d",
                    db,
                    "-c",
                    "SELECT 1",
                ])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if ok {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let logs = Command::new("docker")
        .args(["logs", "--tail", "40", container])
        .output()
        .map(|o| {
            format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            )
        })
        .unwrap_or_default();
    Err(format!(
        "timed out waiting for PG19 container {container} on port {port}; logs:\n{logs}"
    ))
}

fn start_primary_and_standby() -> Result<Pg19PrimaryStandbyDocker, String> {
    let pid = std::process::id();
    let net = format!("aifina-p21-e2e-net-{pid}");
    let primary_c = format!("aifina-p21-e2e-pri-{pid}");
    let standby_c = format!("aifina-p21-e2e-ro-{pid}");
    let primary_port = free_tcp_port()?;
    let standby_port = free_tcp_port()?;
    let db_name = "aifina_e2e_test".to_owned();
    let super_pw = "aifina_test_pw".to_owned();

    let _ = Command::new("docker")
        .args(["rm", "-f", &standby_c, &primary_c])
        .output();
    let _ = Command::new("docker")
        .args(["network", "rm", &net])
        .output();

    let net_out = Command::new("docker")
        .args(["network", "create", &net])
        .output()
        .map_err(|e| format!("docker network create failed: {e}"))?;
    if !net_out.status.success() {
        return Err(format!(
            "docker network create stderr: {}",
            String::from_utf8_lossy(&net_out.stderr)
        ));
    }

    let init_dir = repo_root().join("infra/pg19/init");
    let init_sql_mount = format!(
        "{}:/docker-entrypoint-initdb.d/00_cluster_roles_and_extensions.sql:ro",
        init_dir
            .join("00_cluster_roles_and_extensions.sql")
            .display()
    );
    let init_sh_mount = format!(
        "{}:/docker-entrypoint-initdb.d/01_configure_role_passwords_and_hba.sh:ro",
        init_dir
            .join("01_configure_role_passwords_and_hba.sh")
            .display()
    );

    // Boot primary using the EXACT shipped init scripts (00_cluster_roles_and_extensions.sql +
    // 01_configure_role_passwords_and_hba.sh) with operator-supplied passwords & replication HBA!
    let pri_out = Command::new("docker")
        .args([
            "run",
            "-d",
            "--rm",
            "--name",
            &primary_c,
            "--network",
            &net,
            "--hostname",
            "pg_primary",
            "-e",
            &format!("POSTGRES_PASSWORD={super_pw}"),
            "-e",
            &format!("POSTGRES_DB={db_name}"),
            "-e",
            "POSTGRES_INITDB_ARGS=--auth-host=scram-sha-256 --auth-local=scram-sha-256",
            "-e",
            "AIFINA_MIGRATOR_PASSWORD=aifina_mig_pw",
            "-e",
            "AIFINA_RUNTIME_PASSWORD=aifina_rt_pw",
            "-e",
            "AIFINA_WORKER_PASSWORD=aifina_wk_pw",
            "-e",
            "AIFINA_CP_RUNTIME_PASSWORD=aifina_cprt_pw",
            "-e",
            "AIFINA_REPLICATOR_PASSWORD=aifina_rep_pw",
            "-e",
            "AIFINA_ENABLE_REPLICATION_HBA=true",
            "-v",
            &init_sql_mount,
            "-v",
            &init_sh_mount,
            "-p",
            &format!("127.0.0.1:{primary_port}:5432"),
            "postgres:19.0-trixie",
            "postgres",
            "-c",
            "password_encryption=scram-sha-256",
            "-c",
            "wal_level=replica",
            "-c",
            "max_wal_senders=6",
            "-c",
            "max_replication_slots=6",
            "-c",
            "hot_standby=on",
            "-c",
            "jit=off",
            "-c",
            "wal_writer_delay=10ms",
            "-c",
            "wal_writer_flush_after=0",
            "-c",
            "timezone=UTC",
        ])
        .output()
        .map_err(|e| format!("docker run primary failed: {e}"))?;
    if !pri_out.status.success() {
        let _ = Command::new("docker")
            .args(["network", "rm", &net])
            .output();
        return Err(format!(
            "docker run primary stderr: {}",
            String::from_utf8_lossy(&pri_out.stderr)
        ));
    }

    if let Err(e) = wait_docker_pg_ready(
        &primary_c,
        primary_port,
        &db_name,
        &super_pw,
        Duration::from_secs(30),
    ) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &primary_c])
            .output();
        let _ = Command::new("docker")
            .args(["network", "rm", &net])
            .output();
        return Err(e);
    }

    // Standby connects directly to primary using ONLY the HBA rule and credentials installed
    // by the shipped `01_configure_role_passwords_and_hba.sh` (ZERO manual HBA patching!).
    let standby_script = "mkdir -p /var/lib/postgresql/standby && rm -rf /var/lib/postgresql/standby/* && \
        PGPASSWORD=aifina_rep_pw pg_basebackup -h pg_primary -p 5432 -U aifina_replicator -D /var/lib/postgresql/standby -Fp -Xs -P -R && \
        chown -R postgres:postgres /var/lib/postgresql/standby && chmod 0700 /var/lib/postgresql/standby && \
        exec gosu postgres postgres -D /var/lib/postgresql/standby -c hot_standby=on -c jit=off -c timezone=UTC";

    let ro_out = Command::new("docker")
        .args([
            "run",
            "-d",
            "--rm",
            "--name",
            &standby_c,
            "--network",
            &net,
            "-p",
            &format!("127.0.0.1:{standby_port}:5432"),
            "--entrypoint",
            "bash",
            "postgres:19.0-trixie",
            "-c",
            standby_script,
        ])
        .output()
        .map_err(|e| format!("docker run standby failed: {e}"))?;
    if !ro_out.status.success() {
        let _ = Command::new("docker")
            .args(["rm", "-f", &primary_c])
            .output();
        let _ = Command::new("docker")
            .args(["network", "rm", &net])
            .output();
        return Err(format!(
            "docker run standby stderr: {}",
            String::from_utf8_lossy(&ro_out.stderr)
        ));
    }

    let inst = Pg19PrimaryStandbyDocker {
        network_name: net,
        primary_container: primary_c,
        standby_container: standby_c,
        primary_port,
        standby_port,
        db_name,
        super_pw,
    };
    wait_docker_pg_ready(
        &inst.standby_container,
        inst.standby_port,
        &inst.db_name,
        &inst.super_pw,
        Duration::from_secs(30),
    )?;
    Ok(inst)
}

async fn connect_su(dsn: &str) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn)
        .map_err(|e| e.to_string())?
        .statement_cache_capacity(0);
    PgPoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

async fn send_http(
    addr: SocketAddr,
    method: Method,
    path: &str,
    headers: Vec<(&str, &str)>,
    body: Option<Vec<u8>>,
) -> Result<(StatusCode, Vec<(String, String)>, Vec<u8>), String> {
    let stream = TcpStream::connect(addr)
        .await
        .map_err(|e| format!("tcp connect failed: {e}"))?;
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| format!("http1 handshake failed: {e}"))?;
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("Host", addr.to_string());
    for (k, v) in headers {
        builder = builder.header(k, v);
    }
    let body_bytes = body.unwrap_or_default();
    let req = builder
        .body(Full::new(Bytes::from(body_bytes)))
        .map_err(|e| e.to_string())?;
    let resp = sender
        .send_request(req)
        .await
        .map_err(|e| format!("send_request failed: {e}"))?;
    let status = resp.status();
    let resp_headers = resp
        .headers()
        .iter()
        .filter_map(|(k, v)| {
            v.to_str()
                .ok()
                .map(|val| (k.as_str().to_ascii_lowercase(), val.to_owned()))
        })
        .collect::<Vec<_>>();
    let collected = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes()
        .to_vec();
    Ok((status, resp_headers, collected))
}

fn header_val<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let needle = name.to_ascii_lowercase();
    headers
        .iter()
        .find(|(k, _)| *k == needle)
        .map(|(_, v)| v.as_str())
}

#[tokio::test]
async fn p21_placement_router_noisy_neighbor_and_standby_lsn_e2e() -> Result<(), String> {
    // --- 0. Shipped Odyssey & Compose config contract checks (Blocker 4 & Major 2) ---
    assert!(
        ODYSSEY_CONF.contains("database \"aifina_pod_0001_ro\"")
            && ODYSSEY_CONF.contains("storage_db \"aifina_pod_0001\""),
        "odyssey.conf RO route must map virtual aifina_pod_0001_ro to physical storage_db aifina_pod_0001"
    );
    assert!(
        !COMPOSE_YML.contains(":-aifina_bootstrap_local")
            && !COMPOSE_YML.contains(":-aifina_replicator_dev"),
        "docker-compose must not contain repository-known default passwords"
    );
    for exposed_port in [
        "\"54320:5432\"",
        "\"5432:5432\"",
        "\"5433:5432\"",
        "\"6432:6432\"",
    ] {
        assert!(
            !COMPOSE_YML.contains(exposed_port),
            "docker-compose must bind {exposed_port} strictly to 127.0.0.1"
        );
    }

    // --- 0b. Fail-closed constructor & binary UUID checks ---
    assert!(
        PrefixedUlid::parse("01933b4a-7f10-7000-8000-000000000001").is_err(),
        "raw UUIDv7 without prefix must be rejected"
    );
    assert!(
        PrefixedUlid::parse("org_01933b4a-7f10-7000-8000-000000000001").is_err(),
        "hyphens/UUIDv7 body must be rejected as prefixed ULID"
    );
    let binary_uuid_bytes = [0x01u8; 16];
    let binary_lossy = String::from_utf8_lossy(&binary_uuid_bytes);
    assert!(
        PrefixedUlid::parse(&binary_lossy).is_err(),
        "raw 16-byte binary UUIDv7 must be rejected"
    );

    let unreachable_res = ApiState::new_production_pg(
        ApiConfig::default(),
        PgServerConfig {
            cp_dsn: "postgres://aifina_cp_runtime:bad@127.0.0.1:1/nonexistent".to_owned(),
            default_pod_id: None,
            default_pod_rw_dsn: None,
            default_pod_ro_dsn: None,
            default_pod_worker_dsn: None,
        },
        CancellationToken::new(),
    )
    .await;
    assert!(
        unreachable_res.is_err(),
        "ApiState::new_production_pg must fail closed on unreachable PG control plane"
    );

    let mig_forbidden_flag = !false;
    let mig_res = ApiState::new_production_pg(
        ApiConfig {
            enable_migrations: mig_forbidden_flag,
            ..ApiConfig::default()
        },
        PgServerConfig {
            cp_dsn: "postgres://aifina_cp_runtime:bad@127.0.0.1:5432/db".to_owned(),
            default_pod_id: None,
            default_pod_rw_dsn: None,
            default_pod_ro_dsn: None,
            default_pod_worker_dsn: None,
        },
        CancellationToken::new(),
    )
    .await;
    match mig_res {
        Err(prob) => assert_eq!(prob.code, "aifina.infra.migrations_forbidden"),
        Ok(_) => return Err("ApiState::new_production_pg must reject migrations".to_owned()),
    }

    // --- 1. Start live PG 19 Primary + Streaming Standby ---
    let pg = start_primary_and_standby()?;
    let su_primary = connect_su(&pg.primary_dsn("postgres", &pg.super_pw)).await?;
    let su_standby = connect_su(&pg.standby_dsn("postgres", &pg.super_pw)).await?;

    let in_recovery: bool = sqlx::query_scalar("SELECT pg_is_in_recovery()")
        .fetch_one(&su_standby)
        .await
        .map_err(|e| e.to_string())?;
    assert!(in_recovery, "standby container must be in recovery mode");

    // Apply CP DDL + Data Plane RLS + core_organization + cmd_receipt/sys_outbox on primary
    apply_control_plane_migrations(&su_primary)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(PG19_BOOTSTRAP_SQL)
        .execute(&su_primary)
        .await
        .map_err(|e| format!("PG19_BOOTSTRAP_SQL failed: {e}"))?;
    sqlx::raw_sql(DATA_PLANE_IDEMPOTENCY_DDL_SQL)
        .execute(&su_primary)
        .await
        .map_err(|e| format!("DATA_PLANE_IDEMPOTENCY_DDL_SQL failed: {e}"))?;
    sqlx::raw_sql(
        "GRANT USAGE ON SCHEMA public TO aifina_runtime; \
         GRANT SELECT ON TABLE public.ref_currency TO aifina_runtime; \
         GRANT SELECT, INSERT, UPDATE ON TABLE public.core_organization TO aifina_runtime; \
         GRANT SELECT, INSERT, UPDATE ON TABLE public.cmd_receipt, public.sys_outbox TO aifina_runtime; \
         GRANT USAGE ON SCHEMA ext TO aifina_runtime; \
         GRANT USAGE ON SCHEMA axioma TO aifina_runtime; \
         GRANT EXECUTE ON FUNCTION axioma.wal_insert_end_lsn() TO aifina_runtime; \
         INSERT INTO public.ref_currency (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at) \
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1775000000) \
         ON CONFLICT (code) DO NOTHING;",
    )
    .execute(&su_primary)
    .await
    .map_err(|e| format!("runtime data-plane grants failed: {e}"))?;

    // Seed Shared Pod + Org A, Org B (noisy neighbor test), Org C (standby WAIT FOR LSN test)
    let pod_id = "pod_shared_01";
    let org_a = OrgId::parse("org_01J00000000000000000000011").map_err(|e| e.to_string())?;
    let org_b = OrgId::parse("org_01J00000000000000000000012").map_err(|e| e.to_string())?;
    let org_c = OrgId::parse("org_01J00000000000000000000013").map_err(|e| e.to_string())?;
    let ten_a = TenantId::parse("ten_01J00000000000000000000011").map_err(|e| e.to_string())?;
    let ten_b = TenantId::parse("ten_01J00000000000000000000012").map_err(|e| e.to_string())?;
    let ten_c = TenantId::parse("ten_01J00000000000000000000013").map_err(|e| e.to_string())?;

    let pod = PodCatalogEntry {
        pod_id: pod_id.to_owned(),
        tier_kind: PodTierKind::SharedPod,
        region_code: "ru-msk-1".to_owned(),
        odyssey_rw_endpoint: pg.primary_dsn("aifina_runtime", "aifina_rt_pw"),
        odyssey_ro_endpoint: pg.standby_dsn("aifina_runtime", "aifina_rt_pw"),
        direct_pg_migrator_dsn_ref: "sec://pod_shared_01/migrator".to_owned(),
        capacity_max_orgs: 150,
        active_orgs_count: 3,
        approx_journal_lines: 0,
        status: PodStatus::OnlineAccepting,
    };
    TenantPodRepo::upsert_pod(&su_primary, &pod)
        .await
        .map_err(|e| e.to_string())?;

    for (ten, org, seq) in [
        (&ten_a, &org_a, 1),
        (&ten_b, &org_b, 2),
        (&ten_c, &org_c, 3),
    ] {
        let acct = TenantAccountRecord {
            id: ten.to_string(),
            owner_identity_id: format!("usr_01J0000000000000000000000{seq}"),
            external_flex_account_uuid: None,
            display_name: format!("Tenant {seq}"),
            tier_plan: "START".to_owned(),
            holding_affinity_hex: None,
        };
        TenantPodRepo::upsert_tenant_account(&su_primary, &acct)
            .await
            .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO aifina_cp.cp_tenant_placement
                 (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank, placement_epoch, freeze_state)
             VALUES ($1, $2, $3, $4, 1, 100, 1, 'ACTIVE')
             ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(org.as_str())
        .bind(ten.as_str())
        .bind(pod_id)
        .bind(&pg.db_name)
        .execute(&su_primary)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO aifina_cp.cp_runtime_authority_ledger
                 (org_id, pod_id, placement_epoch, active_writer_lineage_id, expected_writer_epoch, high_water_hlc)
             VALUES ($1, $2, 1, $3, 1, 'hlc_init')
             ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(org.as_str())
        .bind(pod_id)
        .bind(format!("lin_{seq}"))
        .execute(&su_primary)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO public.core_organization
                 (id, created_at, name, country_jurisdiction_id, functional_currency, tenant_account_id)
             VALUES ($1, 1775000000, $2, 'RU', 'RUB', $3)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(org.as_str())
        .bind(format!("Org {seq} LLC"))
        .bind(ten.as_str())
        .execute(&su_primary)
        .await
        .map_err(|e| e.to_string())?;
    }

    // Wait briefly for standby to catch up initial schema & rows via WAL
    let sync_lsn: String = sqlx::query_scalar("SELECT pg_current_wal_lsn()::text")
        .fetch_one(&su_primary)
        .await
        .map_err(|e| e.to_string())?;
    let wait_init = format!(
        "WAIT FOR LSN '{sync_lsn}' WITH (MODE 'standby_replay', TIMEOUT '5000ms', NO_THROW);"
    );
    let init_wait_res: String = sqlx::query_scalar(AssertSqlSafe(wait_init))
        .fetch_one(&su_standby)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        init_wait_res, "success",
        "standby must replay initial bootstrap DDL cleanly"
    );

    // --- 2. Build live server via ApiState::new_production_pg (including isolated WorkerPool!) ---
    let pg_cfg = PgServerConfig {
        cp_dsn: pg.primary_dsn("aifina_cp_runtime", "aifina_cprt_pw"),
        default_pod_id: Some(pod_id.to_owned()),
        default_pod_rw_dsn: Some(pg.primary_dsn("aifina_runtime", "aifina_rt_pw")),
        default_pod_ro_dsn: Some(pg.standby_dsn("aifina_runtime", "aifina_rt_pw")),
        default_pod_worker_dsn: Some(pg.primary_dsn("aifina_worker", "aifina_wk_pw")),
    };
    let prod_state = Arc::new(
        ApiState::new_production_pg(
            ApiConfig::default(),
            pg_cfg.clone(),
            CancellationToken::new(),
        )
        .await
        .map_err(|p| format!("new_production_pg failed: {}", p.detail))?,
    );
    // Major 6: Production constructs an isolated BackgroundWorker pool (`aifina_worker`)!
    let worker_pool = prod_state
        .worker_pool
        .clone()
        .ok_or("ApiState::new_production_pg must construct isolated BackgroundWorker pool")?;
    let worker_ctx = TenantCtx {
        tenant_id: ten_c.clone(),
        org_id: org_c.clone(),
        actor_id: ActorId::parse("usr_01J00000000000000000000013").map_err(|e| e.to_string())?,
        actor_kind: ActorKind::Service,
        session_id: SessionId::parse("ses_01J00000000000000000000013")
            .map_err(|e| e.to_string())?,
        active_role_id: "system_worker".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
    };
    let worker_prologue = TenantPrologueCtx::from_verified_tenant_ctx(&worker_ctx, 1, false)
        .map_err(|e| e.to_string())?;
    let worker_chunks = batch_insert_outbox_chunked_on_worker(
        &worker_pool,
        &worker_prologue,
        &[OutboxEvent {
            event_id: CommandReceiptId::generate().into(),
            org_id: org_c.clone(),
            topic: "worker.bootstrap.check".to_owned(),
            payload_jcs: r#"{"ok":true}"#.to_owned(),
            occurred_at_utc_ms: 1_775_000_000_000,
        }],
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(worker_chunks, 1);

    // Seed L1 route hint for Org A, Org B, Org C (pointing to pod_shared_01 epoch 1)
    let rw_l1_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.primary_dsn("aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::HttpOltp,
        max_connections: 16,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let ro_l1_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.standby_dsn("aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::ReadOnlyStandby,
        max_connections: 16,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    if let Some(ref router) = prod_state.placement_router {
        for org in [&org_a, &org_b, &org_c] {
            router.seed_l1_route(PodRoute {
                org_id: org.to_string(),
                pod_id: pod_id.to_owned(),
                tier_kind: PodTierKind::SharedPod,
                db_name: pg.db_name.clone(),
                placement_epoch: 1,
                freeze_state: PlacementFreezeState::Active,
                rw_pool: rw_l1_pool.clone(),
                ro_pool: ro_l1_pool.clone(),
            });
        }
    }

    let actor_a = ActorId::parse("usr_01J00000000000000000000011").map_err(|e| e.to_string())?;
    let actor_b = ActorId::parse("usr_01J00000000000000000000012").map_err(|e| e.to_string())?;
    let actor_c = ActorId::parse("usr_01J00000000000000000000013").map_err(|e| e.to_string())?;
    let ses_a = SessionId::parse("ses_01J00000000000000000000011").map_err(|e| e.to_string())?;
    let ses_b = SessionId::parse("ses_01J00000000000000000000012").map_err(|e| e.to_string())?;
    let ses_c = SessionId::parse("ses_01J00000000000000000000013").map_err(|e| e.to_string())?;

    for (tok, ten, org, act, ses) in [
        ("tok_org_a", &ten_a, &org_a, &actor_a, &ses_a),
        ("tok_org_b", &ten_b, &org_b, &actor_b, &ses_b),
        ("tok_org_c", &ten_c, &org_c, &actor_c, &ses_c),
    ] {
        prod_state.register_bearer_session(
            tok,
            BearerSession {
                tenant_id: ten.clone(),
                org_id: org.clone(),
                actor_id: act.clone(),
                actor_kind: ActorKind::Human,
                session_id: ses.clone(),
                active_role_id: "role_chief_accountant".to_owned(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: String::new(),
                read_sensitive: false,
            },
        );
    }

    let app = build_router(Arc::clone(&prod_state));
    let listener = TokioTcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let prod_addr = listener.local_addr().map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // Reject override headers fail-closed
    for (hdr, val) in [
        ("X-Org-Concurrency-Limit", "10"),
        ("X-Org-Wait-Timeout-Ms", "5000"),
        ("X-Rate-Limit-Override", "true"),
    ] {
        let (st, _, _) = send_http(
            prod_addr,
            Method::GET,
            "/api/v1/org/current",
            vec![("Authorization", "Bearer tok_org_c"), (hdr, val)],
            None,
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "header {hdr}={val} must fail closed"
        );
    }

    // Write via POST on Org C -> propagates post-commit X-Wal-Lsn header
    let body_c1 = br#"{"bookCode":"IFRS","memo":"Standby sync check 1"}"#.to_vec();
    let (st_w1, hdr_w1, resp_w1) = send_http(
        prod_addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        vec![
            ("Authorization", "Bearer tok_org_c"),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-e2e-standby-write-001"),
        ],
        Some(body_c1.clone()),
    )
    .await?;
    assert_eq!(
        st_w1,
        StatusCode::CREATED,
        "Org C POST 1 failed: {}",
        String::from_utf8_lossy(&resp_w1)
    );
    let lsn1 = header_val(&hdr_w1, "x-wal-lsn")
        .ok_or("missing X-Wal-Lsn on write response")?
        .to_owned();

    // Read on Org C with X-Min-Wal-Lsn -> Standby WAIT FOR LSN 'success' -> standby_replica!
    let (st_r1, hdr_r1, body_r1) = send_http(
        prod_addr,
        Method::GET,
        "/api/v1/org/current",
        vec![
            ("Authorization", "Bearer tok_org_c"),
            ("X-Min-Wal-Lsn", &lsn1),
        ],
        None,
    )
    .await?;
    assert_eq!(st_r1, StatusCode::OK);
    assert_eq!(
        header_val(&hdr_r1, "x-read-route"),
        Some("standby_replica"),
        "synced standby read must return X-Read-Route: standby_replica; body={}",
        String::from_utf8_lossy(&body_r1)
    );
    let json_r1: Value = serde_json::from_slice(&body_r1).map_err(|e| e.to_string())?;
    assert_eq!(json_r1["data"]["orgVisible"], json!(true));
    assert_eq!(json_r1["data"]["outboxCount"], json!(2)); // 1 worker bootstrap + 1 POST write

    // Blocker 1: Verify Barrier 6 completed replay returns 201 EVEN WITH KillSwitch active
    // AND preserves original frozen metadata (requestId, cmdReceiptId, policyEpoch) byte-for-byte
    // across BOTH same-server replay AND a completely separate second server instance (restart)!
    let json_w1: Value = serde_json::from_slice(&resp_w1).map_err(|e| e.to_string())?;
    prod_state.set_kill_switch(KillSwitchSnapshot {
        engaged: true,
        reason: "incident_freeze".to_owned(),
        retryable: true,
    });
    let (st_replay, _hdr_replay, body_replay) = send_http(
        prod_addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        vec![
            ("Authorization", "Bearer tok_org_c"),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-e2e-standby-write-001"),
        ],
        Some(body_c1.clone()),
    )
    .await?;
    assert_eq!(
        st_replay,
        StatusCode::CREATED,
        "Barrier 6 replay must precede Barrier 7 KillSwitch even with PlacementRouter wired"
    );
    let json_replay: Value = serde_json::from_slice(&body_replay).map_err(|e| e.to_string())?;
    assert_eq!(json_replay["meta"]["idempotencyReplayed"], json!(true));
    assert_eq!(
        json_replay["meta"]["requestId"], json_w1["meta"]["requestId"],
        "replay must preserve original requestId (zero metadata rebuild)"
    );
    assert_eq!(
        json_replay["meta"]["cmdReceiptId"], json_w1["meta"]["cmdReceiptId"],
        "replay must preserve original cmdReceiptId"
    );
    assert_eq!(
        json_replay["meta"]["policyEpoch"], json_w1["meta"]["policyEpoch"],
        "replay must preserve original policyEpoch"
    );
    assert_eq!(json_replay["data"], json_w1["data"]);

    // Spin up a brand-new Server 2 (empty in-memory state, simulating restart / peer replica)
    // with a HIGHER policy_epoch=2 and KillSwitch engaged, and replay the SAME Idempotency-Key!
    let prod_state_2 = Arc::new(
        ApiState::new_production_pg(ApiConfig::default(), pg_cfg, CancellationToken::new())
            .await
            .map_err(|p| format!("server 2 new_production_pg failed: {}", p.detail))?,
    );
    prod_state_2.register_bearer_session(
        "tok_org_c_srv2",
        BearerSession {
            tenant_id: ten_c.clone(),
            org_id: org_c.clone(),
            actor_id: actor_c.clone(),
            actor_kind: ActorKind::Human,
            session_id: ses_c.clone(),
            active_role_id: "role_chief_accountant".to_owned(),
            policy_epoch: 2,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );
    prod_state_2.set_kill_switch(KillSwitchSnapshot {
        engaged: true,
        reason: "peer_server_freeze".to_owned(),
        retryable: true,
    });
    let app2 = build_router(Arc::clone(&prod_state_2));
    let listener2 = TokioTcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let prod_addr_2 = listener2.local_addr().map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = axum::serve(listener2, app2).await;
    });

    let (st_replay_2, _hdr_replay_2, body_replay_2) = send_http(
        prod_addr_2,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        vec![
            ("Authorization", "Bearer tok_org_c_srv2"),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-e2e-standby-write-001"),
        ],
        Some(body_c1),
    )
    .await?;
    assert_eq!(
        st_replay_2,
        StatusCode::CREATED,
        "Server 2 must replay PG-persisted cmd_receipt cleanly across restarts/peers"
    );
    assert_eq!(
        body_replay_2, body_replay,
        "Server 2 replay must match Server 1 stored JCS receipt BYTE-FOR-BYTE even with different policyEpoch/correlationId"
    );
    // Verify strictly 0 duplicate outbox events committed in PG across both replays!
    let outbox_cnt_after_replays: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.sys_outbox WHERE org_id = $1 AND topic = 'ledger.post_manual_memo'",
    )
    .bind(org_c.as_str())
    .fetch_one(&su_primary)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        outbox_cnt_after_replays, 1,
        "cross-server HTTP retries MUST commit strictly 1 outbox event in PG"
    );
    prod_state.set_kill_switch(KillSwitchSnapshot::default());

    // Pause WAL replay on standby, mutate again on primary, assert 500ms timeout -> primary_fallback!
    sqlx::query("SELECT pg_wal_replay_pause()")
        .execute(&su_standby)
        .await
        .map_err(|e| e.to_string())?;

    let body_c2 = br#"{"bookCode":"IFRS","memo":"Primary fallback check 2"}"#.to_vec();
    let (st_w2, hdr_w2, resp_w2) = send_http(
        prod_addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        vec![
            ("Authorization", "Bearer tok_org_c"),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-e2e-standby-write-002"),
        ],
        Some(body_c2),
    )
    .await?;
    assert_eq!(
        st_w2,
        StatusCode::CREATED,
        "Org C POST 2 failed: {}",
        String::from_utf8_lossy(&resp_w2)
    );
    let lsn2 = header_val(&hdr_w2, "x-wal-lsn")
        .ok_or("missing X-Wal-Lsn on POST 2")?
        .to_owned();

    let fb_start = Instant::now();
    let (st_r2, hdr_r2, body_r2) = send_http(
        prod_addr,
        Method::GET,
        "/api/v1/org/current",
        vec![
            ("Authorization", "Bearer tok_org_c"),
            ("X-Min-Wal-Lsn", &lsn2),
        ],
        None,
    )
    .await?;
    let fb_elapsed = fb_start.elapsed();
    assert_eq!(st_r2, StatusCode::OK);
    assert!(
        fb_elapsed >= Duration::from_millis(450),
        "paused standby WAIT FOR LSN must wait ~500ms before fallback (elapsed={fb_elapsed:?})"
    );
    assert_eq!(
        header_val(&hdr_r2, "x-read-route"),
        Some("primary_fallback"),
        "paused standby read must fall back to primary; body={}",
        String::from_utf8_lossy(&body_r2)
    );
    let json_r2: Value = serde_json::from_slice(&body_r2).map_err(|e| e.to_string())?;
    assert_eq!(
        json_r2["data"]["outboxCount"],
        json!(3),
        "primary fallback must return fresh committed outboxCount=3 (0 stale reads)"
    );

    sqlx::query("SELECT pg_wal_replay_resume()")
        .execute(&su_standby)
        .await
        .map_err(|e| e.to_string())?;

    // --- 3. Live HTTP Noisy Neighbor Shield: 20 slow Org A vs fast Org B on Shared Pod ---
    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.primary_dsn("aifina_cp_runtime", "aifina_cprt_pw"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 8,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let rw_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.primary_dsn("aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::HttpOltp,
        max_connections: 32,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let ro_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.standby_dsn("aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::ReadOnlyStandby,
        max_connections: 16,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let nn_router = Arc::new(PlacementRouter::with_control_plane(cp_pool));
    nn_router.register_pod_pools(pod_id, rw_pool.clone(), ro_pool.clone());
    for org in [&org_a, &org_b] {
        nn_router.seed_l1_route(PodRoute {
            org_id: org.to_string(),
            pod_id: pod_id.to_owned(),
            tier_kind: PodTierKind::SharedPod,
            db_name: pg.db_name.clone(),
            placement_epoch: 1,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: rw_pool.clone(),
            ro_pool: ro_pool.clone(),
        });
    }

    let nn_bucket = Arc::new(PerOrgTokenBucket::new());
    let pg_bus: Arc<dyn CommandBus> = Arc::new(PgCommandBus::new_pre_admitted(
        Arc::clone(&nn_router),
        Arc::clone(&nn_bucket),
    ));
    let nn_query: Arc<dyn SemanticQuery> = Arc::new(PgSemanticQuery::new(Arc::clone(&nn_router)));

    let nn_state = Arc::new(ApiState::with_pg_components(
        ApiConfig::default(),
        nn_router,
        nn_bucket,
        pg_bus,
        nn_query,
        CancellationToken::new(),
    ));
    // Major 5: Hold 2_000 ms INSIDE the open PostgreSQL TX2 (`SELECT pg_sleep(2.0)`) for Org A
    // so Org B's latency is measured with 4 REAL open PG transactions saturating Org A's slots!
    nn_state.set_org_pg_tx_slow_hold(Some((org_a.to_string(), 2_000)));
    for (tok, ten, org, act, ses) in [
        ("tok_nn_a", &ten_a, &org_a, &actor_a, &ses_a),
        ("tok_nn_b", &ten_b, &org_b, &actor_b, &ses_b),
    ] {
        nn_state.register_bearer_session(
            tok,
            BearerSession {
                tenant_id: ten.clone(),
                org_id: org.clone(),
                actor_id: act.clone(),
                actor_kind: ActorKind::Human,
                session_id: ses.clone(),
                active_role_id: "role_chief_accountant".to_owned(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: String::new(),
                read_sensitive: false,
            },
        );
    }

    let nn_app = build_router(Arc::clone(&nn_state));
    let nn_listener = TokioTcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let nn_addr = nn_listener.local_addr().map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = axum::serve(nn_listener, nn_app).await;
    });

    // Warm Org B pool & route once so Org B latency measurement reflects query/admission latency
    let (warm_st, _, _) = send_http(
        nn_addr,
        Method::GET,
        "/api/v1/org/current",
        vec![("Authorization", "Bearer tok_nn_b")],
        None,
    )
    .await?;
    assert_eq!(warm_st, StatusCode::OK);

    // Fire 20 concurrent slow Org A requests
    let mut handles = Vec::with_capacity(20);
    let seq = Arc::new(AtomicU64::new(0));
    for _ in 0..20usize {
        let idx = seq.fetch_add(1, Ordering::SeqCst);
        handles.push(tokio::spawn(async move {
            let t0 = Instant::now();
            let idem = format!("idem-e2e-noisy-neighbor-a-{idx:02}");
            let res = send_http(
                nn_addr,
                Method::POST,
                "/api/v1/ledger/manual-operations",
                vec![
                    ("Authorization", "Bearer tok_nn_a"),
                    ("Content-Type", "application/json"),
                    ("Idempotency-Key", &idem),
                ],
                Some(format!(r#"{{"bookCode":"IFRS","memo":"slow-{idx}"}}"#).into_bytes()),
            )
            .await;
            (res, t0.elapsed())
        }));
    }

    // Wait until PostgreSQL `pg_stat_activity` CONFIRMS 4 REAL open PG transactions for Org A
    // executing `pg_sleep` inside TX2 before benchmarking Org B!
    let wait_pg_active_deadline = Instant::now() + Duration::from_secs(3);
    let mut live_pg_sleep_tx = 0i64;
    while Instant::now() < wait_pg_active_deadline {
        live_pg_sleep_tx = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE usename = 'aifina_runtime' AND state = 'active' AND query LIKE '%pg_sleep%'",
        )
        .fetch_one(&su_primary)
        .await
        .map_err(|e| e.to_string())?;
        if live_pg_sleep_tx == 4 && nn_state.active_slow_org_pg_tx() == 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        live_pg_sleep_tx, 4,
        "pg_stat_activity must show exactly 4 real active slow PG transactions for Org A"
    );
    assert_eq!(
        nn_state.active_slow_org_pg_tx(),
        HARD_MAX_CONCURRENT_OLTP_PER_ORG,
        "Org A must saturate at exactly 4 active PG transactions"
    );

    let org_b_t0 = Instant::now();
    let (org_b_st, _, org_b_body) = send_http(
        nn_addr,
        Method::GET,
        "/api/v1/org/current",
        vec![("Authorization", "Bearer tok_nn_b")],
        None,
    )
    .await?;
    let org_b_elapsed = org_b_t0.elapsed();
    assert_eq!(
        org_b_st,
        StatusCode::OK,
        "Org B failed during Org A storm: {}",
        String::from_utf8_lossy(&org_b_body)
    );
    assert!(
        org_b_elapsed < Duration::from_millis(30),
        "Org B on same SHARED_POD must return 200 in < 30ms with 4 real Org A PG txs open (actual={org_b_elapsed:?})"
    );

    // Collect all 20 Org A outcomes
    let mut created_cnt = 0usize;
    let mut rate_limited_cnt = 0usize;
    for h in handles {
        let (res, elapsed) = h.await.map_err(|e| e.to_string())?;
        let (st, hdrs, body) = res?;
        if st == StatusCode::CREATED {
            created_cnt += 1;
        } else if st == StatusCode::TOO_MANY_REQUESTS {
            rate_limited_cnt += 1;
            assert!(
                elapsed <= Duration::from_millis(1_500),
                "excess wait MUST fail strictly within <= 1500ms budget (actual={elapsed:?})"
            );
            assert_eq!(header_val(&hdrs, "retry-after"), Some("1"));
            let prob: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
            assert_eq!(prob["code"], json!("aifina.infra.rate_limited"));
            assert_eq!(prob["status"], json!(429));
            let recanon = aifina_core::canonicalize_jcs_bytes(&prob).map_err(|e| e.to_string())?;
            assert_eq!(
                body, recanon,
                "429 response body must be canonical RFC 8785 JCS"
            );
        } else {
            return Err(format!(
                "unexpected Org A status {st}: {}",
                String::from_utf8_lossy(&body)
            ));
        }
    }

    assert_eq!(
        nn_state.peak_slow_org_pg_tx(),
        HARD_MAX_CONCURRENT_OLTP_PER_ORG,
        "peak concurrent open PG transactions for Org A must be strictly 4"
    );
    assert_eq!(created_cnt, 4, "first 4 Org A requests must complete");
    assert_eq!(
        rate_limited_cnt, 16,
        "remaining 16 Org A requests must return 429 aifina.infra.rate_limited"
    );

    Ok(())
}
