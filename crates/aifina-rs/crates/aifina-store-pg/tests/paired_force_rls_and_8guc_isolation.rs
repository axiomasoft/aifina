//! Live PG 19 + Axum 0.8 HTTP 64-concurrency isolation, WORM (`42501` runtime/worker vs `55000`
//! owner trigger), `InitPlan` EXPLAIN, `TenantTx` admission, and Dual-DB `T12 fin_entry_seal`
//! parity suite (`P2.2 §4.1, §4.3`, Material #23 §4).

#![forbid(unsafe_code)]

use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::process::Command;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router};
use aifina_core::{ActorId, ActorKind, OrgId, PrefixedUlid, SessionId, TenantId};
use aifina_ports::{CommandBus, SemanticQuery};
use aifina_schema_gen::{baseline_table_specs, compile_all_sqlite_migration};
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, DataPlanePoolFactory, MAX_OLTP_STATEMENT_TIMEOUT_MS,
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL, PerOrgTokenBucket,
    PgCommandBus, PgSemanticQuery, PgStoreError, PlacementRouter, PodTierKind, PoolFactoryConfig,
    PoolProfile, TenantPrologueCtx, TenantTx, TenantTxPrologue, apply_control_plane_migrations,
    claim_cmd_receipt_pg19, complete_cmd_receipt_cas_pg19, probe_cmd_receipt_pg19,
    record_cmd_receipt_wal_lsn_pg19, t07_safe_chunk_rows,
};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool, Row};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

const CLUSTER_INIT_SQL: &str =
    include_str!("../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");

struct TestPg19 {
    container: String,
    port: u16,
    db: String,
}

impl TestPg19 {
    fn start(tag: &str) -> Result<Self, String> {
        let l = StdTcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = l.local_addr().map_err(|e| e.to_string())?.port();
        drop(l);
        let container = format!("aifina-p22-{tag}-{}-{port}", std::process::id());
        let _ = Command::new("docker")
            .args(["rm", "-f", &container])
            .output();
        let out = Command::new("docker")
            .args([
                "run",
                "-d",
                "--rm",
                "--name",
                &container,
                "-e",
                "POSTGRES_PASSWORD=aifina_p22_su_pw",
                "-e",
                "POSTGRES_DB=aifina_p22_db",
                "-p",
                &format!("127.0.0.1:{port}:5432"),
                "postgres:19.0-trixie",
                "postgres",
                "-c",
                "password_encryption=scram-sha-256",
                "-c",
                "jit=off",
                "-c",
                "timezone=UTC",
            ])
            .output()
            .map_err(|e| format!("docker run failed: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let ok = Command::new("docker")
                .args([
                    "exec",
                    "-e",
                    "PGPASSWORD=aifina_p22_su_pw",
                    &container,
                    "psql",
                    "-h",
                    "127.0.0.1",
                    "-U",
                    "postgres",
                    "-d",
                    "aifina_p22_db",
                    "-c",
                    "SELECT 1",
                ])
                .output()
                .is_ok_and(|o| o.status.success());
            if ok && std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                break;
            }
            if Instant::now() >= deadline {
                let _ = Command::new("docker")
                    .args(["rm", "-f", &container])
                    .output();
                return Err("timed out waiting for pg19 container".to_owned());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(Self {
            container,
            port,
            db: "aifina_p22_db".to_owned(),
        })
    }

    fn dsn(&self, user: &str, pw: &str) -> String {
        format!("postgres://{user}:{pw}@127.0.0.1:{}/{}", self.port, self.db)
    }
}

impl Drop for TestPg19 {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.container])
            .output();
    }
}

async fn connect_raw(dsn: &str, max_conns: u32) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    PgPoolOptions::new()
        .max_connections(max_conns)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

async fn bootstrap_db(pg: &TestPg19) -> Result<PgPool, String> {
    let su = connect_raw(&pg.dsn("postgres", "aifina_p22_su_pw"), 8).await?;
    sqlx::raw_sql(AssertSqlSafe(CLUSTER_INIT_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("cluster init: {e}"))?;
    sqlx::raw_sql(
        "ALTER ROLE aifina_migrator   WITH PASSWORD 'aifina_mig_pw'; \
         ALTER ROLE aifina_runtime    WITH PASSWORD 'aifina_rt_pw'; \
         ALTER ROLE aifina_worker     WITH PASSWORD 'aifina_wrk_pw'; \
         ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_pw'; \
         ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rep_pw';",
    )
    .execute(&su)
    .await
    .map_err(|e| format!("role passwords: {e}"))?;
    sqlx::raw_sql(AssertSqlSafe(PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("0002 migration: {e}"))?;
    apply_control_plane_migrations(&su)
        .await
        .map_err(|e| format!("cp migrations: {e}"))?;
    // Run FRESH generated 0003 DDL BEFORE DATA_PLANE_IDEMPOTENCY_DDL_SQL so `cmd_receipt`
    // is created strictly by `aifina-schema-gen` (Regression: Major 3).
    sqlx::raw_sql(AssertSqlSafe(PG19_SDK_BASELINE_TABLES_RLS_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("0003 migration: {e}"))?;
    sqlx::raw_sql(AssertSqlSafe(DATA_PLANE_IDEMPOTENCY_DDL_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("dp idemp ddl: {e}"))?;
    Ok(su)
}

async fn send_http(
    addr: SocketAddr,
    method: Method,
    path: &str,
    bearer: &str,
    idemp_key: Option<&str>,
    body_json: Option<Value>,
) -> Result<(StatusCode, Value), String> {
    let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let payload = body_json
        .map(|v| serde_json::to_vec(&v).unwrap_or_default())
        .unwrap_or_default();
    let mut req_builder = Request::builder()
        .method(method)
        .uri(path)
        .header("Host", addr.to_string())
        .header("Authorization", format!("Bearer {bearer}"))
        .header("Content-Type", "application/json");
    if let Some(ik) = idemp_key {
        req_builder = req_builder.header("Idempotency-Key", ik);
    }
    let req = req_builder
        .body(Full::new(Bytes::from(payload)))
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let body_bytes = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let val = serde_json::from_slice::<Value>(&body_bytes).unwrap_or_else(|_| json!({}));
    Ok((status, val))
}

#[tokio::test]
async fn concurrent_64_http_flows_with_rollbacks_timeouts_and_initplan() -> Result<(), String> {
    // 0. Pre-checkout validation & t07_safe_chunk_rows guardrails (no DB needed)
    assert!(t07_safe_chunk_rows(40) <= 500 && t07_safe_chunk_rows(40) * 40 <= 16_000);
    let invalid_prologue = TenantPrologueCtx {
        tenant_id: "bad_id".to_owned(),
        org_id: "org_01J00000000000000000000001".to_owned(),
        actor_id: "usr_01J00000000000000000000001".to_owned(),
        active_persona: "builtin.owner".to_owned(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        sandbox: false,
        placement_epoch: 1,
    };
    assert!(matches!(
        invalid_prologue.validate(),
        Err(PgStoreError::InvalidPrologue(_))
    ));
    let invalid_persona = TenantPrologueCtx {
        tenant_id: "ten_01J00000000000000000000001".to_owned(),
        org_id: "org_01J00000000000000000000001".to_owned(),
        actor_id: "usr_01J00000000000000000000001".to_owned(),
        active_persona: "bad persona; DROP TABLE".to_owned(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        sandbox: false,
        placement_epoch: 1,
    };
    assert!(matches!(
        invalid_persona.validate(),
        Err(PgStoreError::InvalidPrologue(_))
    ));

    // 1. Boot live PG 19 + Control Plane + Data Plane + real Axum 0.8 server on 127.0.0.1:0
    let pg = TestPg19::start("http64")?;
    let su = bootstrap_db(&pg).await?;

    let ten_id = TenantId::parse("ten_01J00000000000000000000011").map_err(|e| e.to_string())?;
    let org_alpha = OrgId::parse("org_01J00000000000000000000011").map_err(|e| e.to_string())?;
    let org_beta = OrgId::parse("org_01J00000000000000000000012").map_err(|e| e.to_string())?;
    let act_alpha = ActorId::parse("usr_01J00000000000000000000011").map_err(|e| e.to_string())?;
    let act_beta = ActorId::parse("usr_01J00000000000000000000012").map_err(|e| e.to_string())?;
    let dir_1 = "dir_01J00000000000000000000011";
    let dir_2 = "dir_01J00000000000000000000012";
    let dir_beta = "dir_01J00000000000000000000013";

    sqlx::query(
        "INSERT INTO public.ref_currency \
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at) \
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000) \
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "INSERT INTO public.core_organization \
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings) \
         VALUES \
         ($1, 1000, 'Org Alpha', 'RU', 'RUB', 'LEGAL_ENTITY', $3, 1, 'ACTIVE', '{}'), \
         ($2, 1000, 'Org Beta',  'RU', 'RUB', 'LEGAL_ENTITY', $3, 1, 'ACTIVE', '{}')",
    )
    .bind(org_alpha.as_str())
    .bind(org_beta.as_str())
    .bind(ten_id.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "INSERT INTO public.ref_direction (id, org_id, created_at, name, name_sort_key, is_active, hierarchy_path) VALUES \
         ($1, $4, 1000, 'Dir 1', 'dir 1', TRUE, '/1'), \
         ($2, $4, 1000, 'Dir 2', 'dir 2', TRUE, '/2'), \
         ($3, $5, 1000, 'Dir Beta', 'dir beta', TRUE, '/1')",
    )
    .bind(dir_1)
    .bind(dir_2)
    .bind(dir_beta)
    .bind(org_alpha.as_str())
    .bind(org_beta.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "INSERT INTO public.ref_article \
         (id, org_id, created_at, name, name_sort_key, is_active, parent_path, is_sensitive, article_kind, nu_deductible_mode) VALUES \
         ('art_01J00000000000000000000011', $1, 1000, 'Alpha Plain', 'alpha plain', TRUE, '/', FALSE, 'PNL_EXP', 'DEDUCTIBLE_100'), \
         ('art_01J00000000000000000000012', $1, 1000, 'Alpha Secret', 'alpha secret', TRUE, '/', TRUE,  'PNL_EXP', 'DEDUCTIBLE_100'), \
         ('art_01J00000000000000000000013', $2, 1000, 'Beta Plain',  'beta plain',  TRUE, '/', FALSE, 'PNL_EXP', 'DEDUCTIBLE_100')",
    )
    .bind(org_alpha.as_str())
    .bind(org_beta.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    // Register CP placement rows (DEDICATED_DB so 64 concurrent HTTP flows exercise full PG pool concurrency without 4-slot shared cap 429)
    let rt_dsn = pg.dsn("aifina_runtime", "aifina_rt_pw");
    let cp_dsn = pg.dsn("aifina_cp_runtime", "aifina_cp_pw");
    let rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: rt_dsn.clone(),
        profile: PoolProfile::HttpOltp,
        max_connections: 32,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let ro_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: rt_dsn.clone(),
        profile: PoolProfile::ReadOnlyStandby,
        max_connections: 32,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: cp_dsn,
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 8,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let router_pg = Arc::new(PlacementRouter::with_control_plane(cp_pool));
    router_pg.register_pod_pools("pod_p22_live", rt_pool.clone(), ro_pool);
    router_pg.seed_l1_route(aifina_store_pg::PodRoute {
        org_id: org_alpha.to_string(),
        pod_id: "pod_p22_live".to_owned(),
        db_name: "aifina_p22_db".to_owned(),
        tier_kind: PodTierKind::DedicatedDb,
        placement_epoch: 1,
        freeze_state: aifina_store_pg::PlacementFreezeState::Active,
        rw_pool: rt_pool.clone(),
        ro_pool: rt_pool.clone(),
    });
    router_pg.seed_l1_route(aifina_store_pg::PodRoute {
        org_id: org_beta.to_string(),
        pod_id: "pod_p22_live".to_owned(),
        db_name: "aifina_p22_db".to_owned(),
        tier_kind: PodTierKind::DedicatedDb,
        placement_epoch: 1,
        freeze_state: aifina_store_pg::PlacementFreezeState::Active,
        rw_pool: rt_pool.clone(),
        ro_pool: rt_pool.clone(),
    });

    let admission = Arc::new(PerOrgTokenBucket::new());
    let cmd_bus: Arc<dyn CommandBus> = Arc::new(PgCommandBus::new_pre_admitted(
        Arc::clone(&router_pg),
        Arc::clone(&admission),
    ));
    let sem_query: Arc<dyn SemanticQuery> = Arc::new(PgSemanticQuery::new(Arc::clone(&router_pg)));

    let shutdown = CancellationToken::new();
    let api_state = Arc::new(ApiState::with_pg_components(
        ApiConfig::default(),
        Arc::clone(&router_pg),
        Arc::clone(&admission),
        cmd_bus,
        sem_query,
        shutdown.clone(),
    ));

    let now_s = jiff::Timestamp::now().as_second();
    for (org, uid, role_id, valid_to) in [
        (&org_alpha, &act_alpha, "builtin.accountant", None),
        (&org_alpha, &act_alpha, "builtin.chief_accountant", None),
        (
            &org_alpha,
            &act_alpha,
            "builtin.auditor",
            Some(now_s + 30 * 86_400),
        ),
        (&org_beta, &act_beta, "builtin.chief_accountant", None),
    ] {
        api_state
            .authz
            .grant_role(
                aifina_authz::UserRoleAssignment {
                    id: format!("asn_prls_{uid}_{role_id}"),
                    org_id: org.clone(),
                    user_id: uid.to_string(),
                    role_id: role_id.to_owned(),
                    valid_from_secs: now_s - 60,
                    valid_to_secs: valid_to,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "paired_rls_e2e".to_owned(),
                },
                aifina_authz::SodGovernanceMode::SoloFasttrack,
            )
            .map_err(|e| e.to_string())?;
    }

    api_state.register_bearer_session(
        "tok_alpha_dir1_plain",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_alpha.clone(),
            actor_id: act_alpha.clone(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "primary_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: dir_1.to_owned(),
            read_sensitive: false,
        },
    );
    api_state.register_bearer_session(
        "tok_beta_full",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_beta.clone(),
            actor_id: act_beta.clone(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        },
    );

    let auditor_session_id = SessionId::generate();
    api_state.register_bearer_session(
        "tok_alpha_auditor",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_alpha.clone(),
            actor_id: act_alpha.clone(),
            actor_kind: ActorKind::Human,
            session_id: auditor_session_id,
            active_role_id: "builtin.auditor".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
        },
    );
    let sandbox_session_id = SessionId::generate();
    api_state.set_session_sandbox(&sandbox_session_id, true);
    api_state.register_bearer_session(
        "tok_alpha_sandbox",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_alpha.clone(),
            actor_id: act_alpha.clone(),
            actor_kind: ActorKind::Human,
            session_id: sandbox_session_id,
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        },
    );

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = build_router(Arc::clone(&api_state));
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // Regression (Major 10): Production router MUST NOT expose `/api/v1/tenancy/rls-probe`!
    let (st_probe_get, _) = send_http(
        addr,
        Method::GET,
        "/api/v1/tenancy/rls-probe",
        "tok_alpha_dir1_plain",
        None,
        None,
    )
    .await?;
    assert_eq!(
        st_probe_get,
        StatusCode::NOT_FOUND,
        "production router must not mount GET /api/v1/tenancy/rls-probe"
    );

    // Regression (Blocker 2): Authenticated `builtin.auditor` can read via HTTP (200 OK)
    // but CANNOT write via HTTP (rejected by FORCE RLS 42501 -> 403 Forbidden)!
    let (st_aud_read, _) = send_http(
        addr,
        Method::GET,
        "/api/v1/org/current",
        "tok_alpha_auditor",
        None,
        None,
    )
    .await?;
    assert_eq!(st_aud_read, StatusCode::OK);
    let aud_write_key = "p22_auditor_write_blocked_0001234";
    let (st_aud_write, val_aud_write) = send_http(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        "tok_alpha_auditor",
        Some(aud_write_key),
        Some(json!({ "bookCode": "RSBU" })),
    )
    .await?;
    assert_eq!(
        st_aud_write,
        StatusCode::FORBIDDEN,
        "builtin.auditor HTTP write must be rejected with 403: {val_aud_write}"
    );
    assert_eq!(
        val_aud_write["code"].as_str(),
        Some("aifina.security.rls_violation")
    );

    // Regression (Major 2): Verified sandbox session MUST NOT claim a production `cmd_receipt`!
    let sb_write_key = "p22_sandbox_receipt_denied_000123";
    let (st_sb_write, val_sb_write) = send_http(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        "tok_alpha_sandbox",
        Some(sb_write_key),
        Some(json!({ "bookCode": "RSBU" })),
    )
    .await?;
    assert_eq!(
        st_sb_write,
        StatusCode::FORBIDDEN,
        "sandbox HTTP write must be rejected at TX1 receipt claim: {val_sb_write}"
    );
    let sb_receipt_cnt: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.cmd_receipt WHERE idempotency_key = $1")
            .bind(sb_write_key)
            .fetch_one(&su)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(
        sb_receipt_cnt, 0,
        "sandbox request must leave 0 production cmd_receipt rows"
    );

    // 2. Launch 64 concurrent live HTTP + TenantTx flows mixing production reads/writes on fresh
    //    generated `cmd_receipt`, intentional ROLLBACKs, statement_timeout aborts, and cross-org attacks!
    let mut handles = Vec::with_capacity(64);
    for idx in 0..64usize {
        let org_a_str = org_alpha.to_string();
        let org_b_str = org_beta.to_string();
        let ten_str = ten_id.to_string();
        let act_a_str = act_alpha.to_string();
        let act_b_str = act_beta.to_string();
        let pool_c = rt_pool.clone();
        handles.push(tokio::spawn(async move {
            match idx % 4 {
                0 => {
                    // Production HTTP read for Org_Alpha + TenantTx verification of Dir_1 & non-sensitive scope
                    let (st, val) = send_http(
                        addr,
                        Method::GET,
                        "/api/v1/org/current",
                        "tok_alpha_dir1_plain",
                        None,
                        None,
                    )
                    .await?;
                    assert_eq!(st, StatusCode::OK, "flow {idx} alpha HTTP read failed: {val}");
                    assert_eq!(val["data"]["orgId"].as_str(), Some(org_a_str.as_str()));
                    assert_eq!(val["data"]["orgVisible"].as_bool(), Some(true));

                    let mut tx = TenantTx::begin(
                        &pool_c,
                        TenantTxPrologue::read(TenantPrologueCtx {
                            tenant_id: ten_str,
                            org_id: org_a_str.clone(),
                            actor_id: act_a_str,
                            active_persona: "primary_accountant".to_owned(),
                            visible_direction_ids: dir_1.to_owned(),
                            read_sensitive: false,
                            sandbox: false,
                            placement_epoch: 1,
                        }),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    let dirs: Vec<(String, String)> =
                        sqlx::query_as("SELECT id, org_id FROM public.ref_direction ORDER BY id")
                            .fetch_all(tx.conn())
                            .await
                            .map_err(|e| e.to_string())?;
                    let arts: Vec<(String, String, bool)> = sqlx::query_as(
                        "SELECT id, org_id, is_sensitive FROM public.ref_article ORDER BY id",
                    )
                    .fetch_all(tx.conn())
                    .await
                    .map_err(|e| e.to_string())?;
                    tx.commit().await.map_err(|e| e.to_string())?;
                    assert_eq!(dirs.len(), 1);
                    assert_eq!(dirs[0].0, dir_1);
                    assert!(
                        arts.iter()
                            .all(|(_, o, sens)| o == &org_a_str && !*sens),
                        "Alpha non-sensitive session leaked foreign or sensitive article: {arts:?}"
                    );
                }
                1 => {
                    // Production HTTP read + fresh generated `cmd_receipt` write for Org_Beta (0 Alpha leaks!)
                    let (st, val) = send_http(
                        addr,
                        Method::GET,
                        "/api/v1/org/current",
                        "tok_beta_full",
                        None,
                        None,
                    )
                    .await?;
                    assert_eq!(st, StatusCode::OK, "flow {idx} beta HTTP read failed: {val}");
                    assert_eq!(val["data"]["orgId"].as_str(), Some(org_b_str.as_str()));

                    let ik = format!("p22_flow_beta_cmd_{idx:04}_01234567");
                    let (st_w, val_w) = send_http(
                        addr,
                        Method::POST,
                        "/api/v1/ledger/manual-operations",
                        "tok_beta_full",
                        Some(&ik),
                        Some(json!({ "bookCode": "RSBU" })),
                    )
                    .await?;
                    assert_eq!(
                        st_w,
                        StatusCode::CREATED,
                        "flow {idx} beta fresh generated cmd_receipt write failed: {val_w}"
                    );
                }
                2 => {
                    // Intentional mid-stream ROLLBACK or statement_timeout abort inside TenantTx
                    let mut tx = TenantTx::begin(
                        &pool_c,
                        TenantTxPrologue::write(TenantPrologueCtx {
                            tenant_id: ten_str,
                            org_id: org_a_str,
                            actor_id: act_a_str,
                            active_persona: "primary_accountant".to_owned(),
                            visible_direction_ids: dir_1.to_owned(),
                            read_sensitive: false,
                            sandbox: false,
                            placement_epoch: 1,
                        })
                        .with_statement_timeout_ms(120),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    if idx % 8 == 2 {
                        let err = tx.sleep_ms_in_tx(300).await;
                        assert!(err.is_err(), "statement_timeout must abort slow tx");
                    }
                    let _ = tx.rollback().await;
                }
                _ => {
                    // Cross-org INSERT attack from Alpha targeting Beta -> SQLSTATE 42501!
                    let mut tx = TenantTx::begin(
                        &pool_c,
                        TenantTxPrologue::write(TenantPrologueCtx {
                            tenant_id: ten_str,
                            org_id: org_a_str,
                            actor_id: act_b_str,
                            active_persona: "primary_accountant".to_owned(),
                            visible_direction_ids: "*".to_owned(),
                            read_sensitive: false,
                            sandbox: false,
                            placement_epoch: 1,
                        }),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    let art_id = PrefixedUlid::generate("art")
                        .map_err(|e| e.to_string())?
                        .to_string();
                    let res = sqlx::query(
                        "INSERT INTO public.ref_article \
                         (id, org_id, created_at, name, name_sort_key, is_active, parent_path, is_sensitive, article_kind, nu_deductible_mode) \
                         VALUES ($1, $2, 1000, 'EvilCrossOrg', 'evilcrossorg', TRUE, '/', FALSE, 'PNL_EXP', 'DEDUCTIBLE_100')",
                    )
                    .bind(&art_id)
                    .bind(&org_b_str)
                    .execute(tx.conn())
                    .await;
                    let _ = tx.rollback().await;
                    assert!(
                        matches!(res, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("42501")),
                        "cross-org INSERT must fail with SQLSTATE 42501, got {res:?}"
                    );
                }
            }
            Ok::<(), String>(())
        }));
    }

    for h in handles {
        h.await.map_err(|e| e.to_string())??;
    }

    // 3. Direct pool checkout WITHOUT TenantTx MUST return 0 rows and app_org_id() IS NULL
    let bare_org: Option<String> = sqlx::query_scalar("SELECT public.app_org_id()")
        .fetch_one(&rt_pool)
        .await
        .map_err(|e| e.to_string())?;
    let bare_cnt: i64 = sqlx::query_scalar("SELECT count(*) FROM public.ref_article")
        .fetch_one(&rt_pool)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        bare_org, None,
        "bare pool connection must have NULL app_org_id()"
    );
    assert_eq!(
        bare_cnt, 0,
        "bare pool connection without TenantTx must see 0 rows"
    );

    // 4. UPDATE visible own row to foreign org_beta -> SQLSTATE 42501 (`PgStoreError::RlsViolation`)
    let mut tx_upd = TenantTx::begin(
        &rt_pool,
        TenantTxPrologue::write(TenantPrologueCtx {
            tenant_id: ten_id.to_string(),
            org_id: org_alpha.to_string(),
            actor_id: act_alpha.to_string(),
            active_persona: "builtin.owner".to_owned(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            sandbox: false,
            placement_epoch: 1,
        })
        .with_statement_timeout_ms(MAX_OLTP_STATEMENT_TIMEOUT_MS + 50_000),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        tx_upd.prologue().effective_statement_timeout_ms(),
        MAX_OLTP_STATEMENT_TIMEOUT_MS
    );
    let upd_err = sqlx::query(
        "UPDATE public.ref_article SET org_id = $1 WHERE id = 'art_01J00000000000000000000011'",
    )
    .bind(org_beta.as_str())
    .execute(tx_upd.conn())
    .await;
    assert!(
        matches!(upd_err, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("42501")),
        "cross-org UPDATE of own row must fail with SQLSTATE 42501, got {upd_err:?}"
    );
    let _ = tx_upd.rollback().await;

    // 5. Indexed EXPLAIN (FORMAT JSON) confirms InitPlan node on `(org_id, ...)`
    let mut tx_exp = TenantTx::begin(
        &rt_pool,
        TenantTxPrologue::read(TenantPrologueCtx {
            tenant_id: ten_id.to_string(),
            org_id: org_alpha.to_string(),
            actor_id: act_alpha.to_string(),
            active_persona: "builtin.owner".to_owned(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            sandbox: false,
            placement_epoch: 1,
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(tx_exp.conn())
        .await
        .map_err(|e| e.to_string())?;
    let row = sqlx::query(
        "EXPLAIN (FORMAT JSON) SELECT id FROM public.ref_article \
         WHERE org_id = (SELECT public.app_org_id()) AND name_sort_key = 'alpha plain'",
    )
    .fetch_one(tx_exp.conn())
    .await
    .map_err(|e| e.to_string())?;
    let plan_txt = row
        .try_get_raw(0)
        .map_err(|e| e.to_string())?
        .as_str()
        .map_err(|e| e.to_string())?
        .to_owned();
    tx_exp.commit().await.map_err(|e| e.to_string())?;
    assert!(
        plan_txt.contains("InitPlan"),
        "EXPLAIN (FORMAT JSON) must contain InitPlan node: {plan_txt}"
    );

    server_handle.abort();
    su.close().await;
    Ok(())
}

#[tokio::test]
async fn worm_roles_42501_vs_owner_55000_and_t12_fin_entry_seal_dual_db_parity()
-> Result<(), String> {
    let pg = TestPg19::start("wormt12")?;
    let su = bootstrap_db(&pg).await?;

    let ten_id = "ten_01J00000000000000000000021";
    let org_id = "org_01J00000000000000000000021";
    let act_id = "usr_01J00000000000000000000021";

    sqlx::query(
        "INSERT INTO public.ref_currency \
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at) \
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000) \
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.core_organization \
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings) \
         VALUES ($1, 1000, 'Worm Org', 'RU', 'RUB', 'LEGAL_ENTITY', $2, 1, 'ACTIVE', '{}')",
    )
    .bind(org_id)
    .bind(ten_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    // Seed 1 row in each required WORM table: sys_audit_record, authz_read_audit, tax_calculation
    sqlx::query(
        "INSERT INTO public.sys_audit_record \
         (id, org_id, created_at, actor_kind, actor_id, action, object_type, object_id, correlation_id) \
         VALUES ('aud_01J00000000000000000000021', $1, 1000, 'human', $2, 'test.create', 'doc', 'doc_1', 'cmd_1')",
    )
    .bind(org_id)
    .bind(act_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.authz_read_audit \
         (id, org_id, created_at, version, user_id, actor_kind, resource_type, resource_id, sensitivity, occurred_at, channel, row_count) \
         VALUES ('ara_01J00000000000000000000021', $1, 1000, 1, $2, 'human', 'pii', 'pii_1', 'pii_subject', 1000, 'rest_export', 1)",
    )
    .bind(org_id)
    .bind(act_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.tax_calculation \
         (id, org_id, created_at, calculated_at, engine_version, ruleset_knowledge_at, facts_hash, facts_snapshot, total_tax_minor, status) \
         VALUES ('txc_01J00000000000000000000021', $1, 1000, 1000, '2.0', 1000, 'abc', '{}', 2200, 'POSTED')",
    )
    .bind(org_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::HttpOltp,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let wrk_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_worker", "aifina_wrk_pw"),
        profile: PoolProfile::BackgroundWorker,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ctx = TenantPrologueCtx {
        tenant_id: ten_id.to_owned(),
        org_id: org_id.to_owned(),
        actor_id: act_id.to_owned(),
        active_persona: "builtin.owner".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch: 1,
    };

    // 1. Under `aifina_runtime` AND `aifina_worker`: UPDATE / DELETE / TRUNCATE -> SQLSTATE 42501!
    for (role_label, pool) in [("aifina_runtime", &rt_pool), ("aifina_worker", &wrk_pool)] {
        for (tbl, upd_sql, del_sql, trunc_sql) in [
            (
                "sys_audit_record",
                "UPDATE public.sys_audit_record SET action = 'tamper'",
                "DELETE FROM public.sys_audit_record",
                "TRUNCATE TABLE public.sys_audit_record",
            ),
            (
                "authz_read_audit",
                "UPDATE public.authz_read_audit SET channel = 'tamper'",
                "DELETE FROM public.authz_read_audit",
                "TRUNCATE TABLE public.authz_read_audit",
            ),
            (
                "tax_calculation",
                "UPDATE public.tax_calculation SET status = 'TAMPER'",
                "DELETE FROM public.tax_calculation",
                "TRUNCATE TABLE public.tax_calculation",
            ),
        ] {
            for (op, sql) in [
                ("UPDATE", upd_sql),
                ("DELETE", del_sql),
                ("TRUNCATE", trunc_sql),
            ] {
                let mut tx = TenantTx::begin(pool, TenantTxPrologue::write(ctx.clone()))
                    .await
                    .map_err(|e| e.to_string())?;
                let res = sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
                    .execute(tx.conn())
                    .await;
                let _ = tx.rollback().await;
                assert!(
                    matches!(res, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("42501")),
                    "{role_label} {op} on WORM {tbl} must fail with 42501, got {res:?}"
                );
            }
        }
    }

    // 2. Under table owner `aifina_owner` (privileges exist): UPDATE / DELETE / TRUNCATE -> SQLSTATE 55000 (`ERR_WORM_IMMUTABLE`)!
    for (tbl, upd_sql, del_sql, trunc_sql) in [
        (
            "sys_audit_record",
            "UPDATE public.sys_audit_record SET action = 'tamper'",
            "DELETE FROM public.sys_audit_record",
            "TRUNCATE TABLE public.sys_audit_record",
        ),
        (
            "authz_read_audit",
            "UPDATE public.authz_read_audit SET channel = 'tamper'",
            "DELETE FROM public.authz_read_audit",
            "TRUNCATE TABLE public.authz_read_audit",
        ),
        (
            "tax_calculation",
            "UPDATE public.tax_calculation SET status = 'TAMPER'",
            "DELETE FROM public.tax_calculation",
            "TRUNCATE TABLE public.tax_calculation",
        ),
    ] {
        for (op, sql) in [
            ("UPDATE", upd_sql),
            ("DELETE", del_sql),
            ("TRUNCATE", trunc_sql),
        ] {
            let mut tx = su.begin().await.map_err(|e| e.to_string())?;
            sqlx::query("SET LOCAL ROLE aifina_owner")
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
            let res = sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
                .execute(&mut *tx)
                .await;
            let _ = tx.rollback().await;
            assert!(
                matches!(res, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("55000") && d.message().contains("ERR_WORM_IMMUTABLE")),
                "aifina_owner {op} on WORM {tbl} must fail with 55000 ERR_WORM_IMMUTABLE, got {res:?}"
            );
        }
    }

    // 3. T12 `fin_entry_seal` full parity in PG 19 (unsealed, 0-line seal, unbalanced seal, balanced
    //    seal, post-seal line append) + Major 1 (shared global row hijack ban) + Major 4 (T11 ref_jurisdiction)!
    let acv_51 = "acv_01J00000000000000000000051";
    let acv_62 = "acv_01J00000000000000000000062";
    sqlx::query(
        "INSERT INTO public.fin_account_version \
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at) \
         VALUES \
         ($1, $3, 1000, 'acc_01J00000000000000000000051', '51', 'balance', 'active', TRUE, '{\"ru\":\"51\"}', '/', '2026-01-01', 1000), \
         ($2, $3, 1000, 'acc_01J00000000000000000000062', '62', 'balance', 'active_passive', TRUE, '{\"ru\":\"62\"}', '/', '2026-01-01', 1000)",
    )
    .bind(acv_51)
    .bind(acv_62)
    .bind(org_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    // 3a. PG 19 unsealed `fin_journal_entry` fails on COMMIT (deferred FK 23503)
    let entry_unsealed = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    let mut tx_unsealed = TenantTx::begin(&rt_pool, TenantTxPrologue::write(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_journal_entry \
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency) \
         VALUES ($1, $2, 1000, $1, 'RSBU', '2026-06-15', '2026-06', 1000, 'Unsealed', 'regular', FALSE, $3, 'RUB')",
    )
    .bind(&entry_unsealed)
    .bind(org_id)
    .bind(act_id)
    .execute(tx_unsealed.conn())
    .await
    .map_err(|e| format!("deferred insert before seal should succeed pre-commit: {e}"))?;
    let commit_err = tx_unsealed.commit().await;
    assert!(
        commit_err.is_err(),
        "PG 19 unsealed fin_journal_entry MUST fail at COMMIT via DEFERRABLE FK to fin_entry_seal"
    );

    // 3b. PG 19 zero-line seal MUST fail with 23514 ERR_LEDGER_MIN_LINES (Blocker 1)
    let entry_empty = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    let mut tx_empty = TenantTx::begin(&rt_pool, TenantTxPrologue::write(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_journal_entry \
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency) \
         VALUES ($1, $2, 1000, $1, 'RSBU', '2026-06-15', '2026-06', 1000, 'ZeroLines', 'regular', FALSE, $3, 'RUB')",
    )
    .bind(&entry_empty)
    .bind(org_id)
    .bind(act_id)
    .execute(tx_empty.conn())
    .await
    .map_err(|e| e.to_string())?;
    let zero_seal = sqlx::query(
        "INSERT INTO public.fin_entry_seal (org_id, entry_id, sealed_at, sealed_by) VALUES ($1, $2, 1000, $3)",
    )
    .bind(org_id)
    .bind(&entry_empty)
    .bind(act_id)
    .execute(tx_empty.conn())
    .await;
    let _ = tx_empty.rollback().await;
    assert!(
        matches!(zero_seal, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("23514") && d.message().contains("ERR_LEDGER_MIN_LINES")),
        "PG 19 sealing 0-line entry must fail with 23514 ERR_LEDGER_MIN_LINES, got {zero_seal:?}"
    );

    // 3c. PG 19 unbalanced 2-line seal MUST fail with 23514 ERR_I1A_BALANCE_MISMATCH
    let entry_unbal = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    let mut tx_unbal = TenantTx::begin(&rt_pool, TenantTxPrologue::write(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_journal_entry \
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency) \
         VALUES ($1, $2, 1000, $1, 'RSBU', '2026-06-15', '2026-06', 1000, 'Unbalanced', 'regular', FALSE, $3, 'RUB')",
    )
    .bind(&entry_unbal)
    .bind(org_id)
    .bind(act_id)
    .execute(tx_unbal.conn())
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_journal_line \
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, is_red_storno, is_sensitive_entry) \
         VALUES \
         ('jln_01J00000000000000000000201', $1, 1000, $2, 'RSBU', 1, 'debit',  $3, 10000, 'RUB', 10000, 0, FALSE, FALSE), \
         ('jln_01J00000000000000000000202', $1, 1000, $2, 'RSBU', 2, 'credit', $4,  9000, 'RUB',  9000, 0, FALSE, FALSE)",
    )
    .bind(org_id)
    .bind(&entry_unbal)
    .bind(acv_51)
    .bind(acv_62)
    .execute(tx_unbal.conn())
    .await
    .map_err(|e| e.to_string())?;
    let unbal_seal = sqlx::query(
        "INSERT INTO public.fin_entry_seal (org_id, entry_id, sealed_at, sealed_by) VALUES ($1, $2, 1000, $3)",
    )
    .bind(org_id)
    .bind(&entry_unbal)
    .bind(act_id)
    .execute(tx_unbal.conn())
    .await;
    let _ = tx_unbal.rollback().await;
    assert!(
        matches!(unbal_seal, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("23514") && d.message().contains("ERR_I1A_BALANCE_MISMATCH")),
        "PG 19 sealing unbalanced entry must fail with 23514 ERR_I1A_BALANCE_MISMATCH, got {unbal_seal:?}"
    );

    // 3d. PG 19 balanced 2-line entry seals & commits cleanly; appending a line after seal FAILS!
    let entry_pg_ok = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    let mut tx_ok = TenantTx::begin(&rt_pool, TenantTxPrologue::write(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_journal_entry \
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency) \
         VALUES ($1, $2, 1000, $1, 'RSBU', '2026-06-15', '2026-06', 1000, 'Balanced', 'regular', FALSE, $3, 'RUB')",
    )
    .bind(&entry_pg_ok)
    .bind(org_id)
    .bind(act_id)
    .execute(tx_ok.conn())
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_journal_line \
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, is_red_storno, is_sensitive_entry) \
         VALUES \
         ('jln_01J00000000000000000000203', $1, 1000, $2, 'RSBU', 1, 'debit',  $3, 25000, 'RUB', 25000, 0, FALSE, FALSE), \
         ('jln_01J00000000000000000000204', $1, 1000, $2, 'RSBU', 2, 'credit', $4, 25000, 'RUB', 25000, 0, FALSE, FALSE)",
    )
    .bind(org_id)
    .bind(&entry_pg_ok)
    .bind(acv_51)
    .bind(acv_62)
    .execute(tx_ok.conn())
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_entry_seal (org_id, entry_id, sealed_at, sealed_by) VALUES ($1, $2, 1000, $3)",
    )
    .bind(org_id)
    .bind(&entry_pg_ok)
    .bind(act_id)
    .execute(tx_ok.conn())
    .await
    .map_err(|e| e.to_string())?;
    tx_ok.commit().await.map_err(|e| e.to_string())?;

    let mut tx_post_seal = TenantTx::begin(&rt_pool, TenantTxPrologue::write(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let post_seal_ins = sqlx::query(
        "INSERT INTO public.fin_journal_line \
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, is_red_storno, is_sensitive_entry) \
         VALUES ('jln_01J00000000000000000000205', $1, 1000, $2, 'RSBU', 3, 'debit', $3, 100, 'RUB', 100, 0, FALSE, FALSE)",
    )
    .bind(org_id)
    .bind(&entry_pg_ok)
    .bind(acv_51)
    .execute(tx_post_seal.conn())
    .await;
    let _ = tx_post_seal.rollback().await;
    assert!(
        matches!(post_seal_ins, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("55000") && d.message().contains("ERR_ENTRY_ALREADY_SEALED")),
        "PG 19 appending line after seal must fail with ERR_ENTRY_ALREADY_SEALED, got {post_seal_ins:?}"
    );

    // 3d-R3. Regression (B1): PG 19 MUST reject a zero-line header borrowing another entry's valid seal!
    let entry_pg_borrow = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    let mut tx_borrow = TenantTx::begin(&rt_pool, TenantTxPrologue::write(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let borrow_ins = sqlx::query(
        "INSERT INTO public.fin_journal_entry \
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency) \
         VALUES ($1, $2, 1000, $3, 'RSBU', '2026-06-15', '2026-06', 1000, 'BorrowedSeal', 'regular', FALSE, $4, 'RUB')",
    )
    .bind(&entry_pg_borrow)
    .bind(org_id)
    .bind(&entry_pg_ok)
    .bind(act_id)
    .execute(tx_borrow.conn())
    .await;
    let _ = tx_borrow.rollback().await;
    assert!(
        matches!(borrow_ins, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("23514")),
        "PG 19 fin_journal_entry referencing another entry's seal MUST fail with 23514 CHECK violation, got {borrow_ins:?}"
    );

    // 3e. Regression (Major 1): `axioma_ledger_guard` CANNOT take ownership of global `authz_role` (org_id IS NULL)
    sqlx::query(
        "INSERT INTO public.authz_role (id, org_id, created_at, version, key, kind, title, status) \
         VALUES ('rol_01J00000000000000000000091', NULL, 1000, 1, 'builtin.global_test', 'builtin', 'Global', 'ACTIVE') \
         ON CONFLICT (id) DO NOTHING",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    let mut tx_guard = su.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL ROLE axioma_ledger_guard")
        .execute(&mut *tx_guard)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("SELECT set_config('axioma.org_id', $1, true)")
        .bind(org_id)
        .execute(&mut *tx_guard)
        .await
        .map_err(|e| e.to_string())?;
    let guard_hijack = sqlx::query(
        "UPDATE public.authz_role SET org_id = $1 WHERE id = 'rol_01J00000000000000000000091'",
    )
    .bind(org_id)
    .execute(&mut *tx_guard)
    .await;
    let _ = tx_guard.rollback().await;
    assert!(
        matches!(guard_hijack, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("42501")),
        "axioma_ledger_guard must be rejected (42501) when attempting to take ownership of global authz_role, got {guard_hijack:?}"
    );

    // 3f. Regression (Major 4): PG 19 T11 `ref_jurisdiction` rejects overlapping active versions (23P01)
    sqlx::query(
        "INSERT INTO public.ref_jurisdiction \
         (id, created_at, valid_from, valid_to, recorded_at, kind, code, path, name_i18n) \
         VALUES ('jur_01J00000000000000000000001', 1000, '2026-01-01', '2026-07-01', 1000, 'country', 'RU', '/RU', '{\"ru\":\"РФ\"}')",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    let jur_overlap = sqlx::query(
        "INSERT INTO public.ref_jurisdiction \
         (id, created_at, valid_from, valid_to, recorded_at, kind, code, path, name_i18n) \
         VALUES ('jur_01J00000000000000000000002', 1000, '2026-06-01', NULL, 1000, 'country', 'RU', '/RU', '{\"ru\":\"РФ v2\"}')",
    )
    .execute(&su)
    .await;
    assert!(
        matches!(jur_overlap, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("23P01")),
        "PG 19 overlapping active ref_jurisdiction versions must fail with 23P01, got {jur_overlap:?}"
    );
    // Adjacent non-overlapping [2026-07-01, NULL) succeeds cleanly!
    sqlx::query(
        "INSERT INTO public.ref_jurisdiction \
         (id, created_at, valid_from, valid_to, recorded_at, kind, code, path, name_i18n) \
         VALUES ('jur_01J00000000000000000000003', 1000, '2026-07-01', NULL, 1000, 'country', 'RU', '/RU', '{\"ru\":\"РФ v2\"}')",
    )
    .execute(&su)
    .await
    .map_err(|e| format!("non-overlapping ref_jurisdiction should succeed: {e}"))?;

    // 4. SQLite 3.54+ STRICT parity (`T01`, `T11`, `T12`, `QtyScaled11`, WORM) using generated schema!
    let sqlite_sql =
        compile_all_sqlite_migration(&baseline_table_specs()).map_err(|e| e.to_string())?;
    let conn = rusqlite::Connection::open_in_memory().map_err(|e| e.to_string())?;
    conn.execute_batch(&sqlite_sql).map_err(|e| e.to_string())?;

    // Seed postable accounts 51 & 62 in SQLite STRICT
    conn.execute(
        "INSERT INTO fin_account_version \
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at) \
         VALUES \
         (?1, ?3, 1000, 'acc_01J00000000000000000000051', '51', 'balance', 'active', 1, '{\"ru\":\"51\"}', '/', '2026-01-01', 1000), \
         (?2, ?3, 1000, 'acc_01J00000000000000000000062', '62', 'balance', 'active_passive', 1, '{\"ru\":\"62\"}', '/', '2026-01-01', 1000)",
        rusqlite::params![acv_51, acv_62, org_id],
    )
    .map_err(|e| format!("sqlite seed accounts: {e}"))?;

    // 4a. Unsealed fin_journal_entry in SQLite STRICT MUST fail at COMMIT via DEFERRABLE FK!
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO fin_journal_entry \
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency) \
         VALUES (?1, ?2, 1000, ?1, 'RSBU', '2026-06-15', '2026-06', 1000, 'Unsealed', 'regular', 0, ?3, 'RUB')",
        rusqlite::params![&entry_unsealed, org_id, act_id],
    )
    .map_err(|e| format!("sqlite deferred insert: {e}"))?;
    let sq_commit = conn.execute_batch("COMMIT;");
    assert!(
        sq_commit.is_err(),
        "SQLite STRICT unsealed fin_journal_entry MUST fail at COMMIT via DEFERRABLE FK"
    );
    let _ = conn.execute_batch("ROLLBACK;");

    // 4b. Zero-line sealed entry in SQLite STRICT MUST FAIL with ERR_LEDGER_MIN_LINES (Blocker 1)!
    let entry_sq_zero = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO fin_journal_entry \
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency) \
         VALUES (?1, ?2, 1000, ?1, 'RSBU', '2026-06-15', '2026-06', 1000, 'ZeroLines', 'regular', 0, ?3, 'RUB')",
        rusqlite::params![&entry_sq_zero, org_id, act_id],
    )
    .map_err(|e| e.to_string())?;
    let sq_zero_seal = conn.execute(
        "INSERT INTO fin_entry_seal (org_id, entry_id, sealed_at, sealed_by) VALUES (?1, ?2, 1000, ?3)",
        rusqlite::params![org_id, &entry_sq_zero, act_id],
    );
    let _ = conn.execute_batch("ROLLBACK;");
    assert!(
        sq_zero_seal
            .as_ref()
            .is_err_and(|e| e.to_string().contains("ERR_LEDGER_MIN_LINES")),
        "SQLite STRICT 0-line seal must fail with ERR_LEDGER_MIN_LINES, got {sq_zero_seal:?}"
    );

    // 4c. Unbalanced 2-line sealed entry in SQLite STRICT MUST FAIL with ERR_I1A_BALANCE_MISMATCH!
    let entry_sq_unbal = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO fin_journal_entry \
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency) \
         VALUES (?1, ?2, 1000, ?1, 'RSBU', '2026-06-15', '2026-06', 1000, 'Unbal', 'regular', 0, ?3, 'RUB')",
        rusqlite::params![&entry_sq_unbal, org_id, act_id],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO fin_journal_line \
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, is_red_storno, is_sensitive_entry) \
         VALUES \
         ('jln_01J00000000000000000000301', ?1, 1000, ?2, 'RSBU', 1, 'debit',  ?3, 10000, 'RUB', 10000, 0, 0, 0), \
         ('jln_01J00000000000000000000302', ?1, 1000, ?2, 'RSBU', 2, 'credit', ?4,  9000, 'RUB',  9000, 0, 0, 0)",
        rusqlite::params![org_id, &entry_sq_unbal, acv_51, acv_62],
    )
    .map_err(|e| e.to_string())?;
    let sq_unbal_seal = conn.execute(
        "INSERT INTO fin_entry_seal (org_id, entry_id, sealed_at, sealed_by) VALUES (?1, ?2, 1000, ?3)",
        rusqlite::params![org_id, &entry_sq_unbal, act_id],
    );
    let _ = conn.execute_batch("ROLLBACK;");
    assert!(
        sq_unbal_seal
            .as_ref()
            .is_err_and(|e| e.to_string().contains("ERR_I1A_BALANCE_MISMATCH")),
        "SQLite STRICT unbalanced seal must fail with ERR_I1A_BALANCE_MISMATCH, got {sq_unbal_seal:?}"
    );

    // 4d. Balanced 2-line sealed entry commits cleanly in SQLite STRICT; post-seal append & WORM UPDATE fail!
    let entry_sealed = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO fin_journal_entry \
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency) \
         VALUES (?1, ?2, 1000, ?1, 'RSBU', '2026-06-15', '2026-06', 1000, 'Sealed', 'regular', 0, ?3, 'RUB')",
        rusqlite::params![&entry_sealed, org_id, act_id],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO fin_journal_line \
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, is_red_storno, is_sensitive_entry) \
         VALUES \
         ('jln_01J00000000000000000000303', ?1, 1000, ?2, 'RSBU', 1, 'debit',  ?3, 25000, 'RUB', 25000, 0, 0, 0), \
         ('jln_01J00000000000000000000304', ?1, 1000, ?2, 'RSBU', 2, 'credit', ?4, 25000, 'RUB', 25000, 0, 0, 0)",
        rusqlite::params![org_id, &entry_sealed, acv_51, acv_62],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO fin_entry_seal (org_id, entry_id, sealed_at, sealed_by) VALUES (?1, ?2, 1000, ?3)",
        rusqlite::params![org_id, &entry_sealed, act_id],
    )
    .map_err(|e| e.to_string())?;
    conn.execute_batch("COMMIT;").map_err(|e| e.to_string())?;

    let sq_post_seal = conn.execute(
        "INSERT INTO fin_journal_line \
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, is_red_storno, is_sensitive_entry) \
         VALUES ('jln_01J00000000000000000000305', ?1, 1000, ?2, 'RSBU', 3, 'debit', ?3, 100, 'RUB', 100, 0, 0, 0)",
        rusqlite::params![org_id, &entry_sealed, acv_51],
    );
    assert!(
        sq_post_seal
            .as_ref()
            .is_err_and(|e| e.to_string().contains("ERR_ENTRY_ALREADY_SEALED")),
        "SQLite post-seal line append must fail with ERR_ENTRY_ALREADY_SEALED, got {sq_post_seal:?}"
    );

    let sq_worm = conn.execute(
        "UPDATE fin_journal_entry SET description = 'tamper' WHERE id = ?1",
        rusqlite::params![&entry_sealed],
    );
    assert!(
        sq_worm
            .as_ref()
            .is_err_and(|e| e.to_string().contains("ERR_WORM_IMMUTABLE")),
        "SQLite WORM UPDATE must fail with ERR_WORM_IMMUTABLE, got {sq_worm:?}"
    );

    // 4d-R3. Regression (B1): SQLite STRICT MUST reject a zero-line header referencing another entry's valid seal!
    let entry_sq_borrow = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    let sq_borrow = conn.execute(
        "INSERT INTO fin_journal_entry \
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency) \
         VALUES (?1, ?2, 1000, ?3, 'RSBU', '2026-06-15', '2026-06', 1000, 'BorrowedSeal', 'regular', 0, ?4, 'RUB')",
        rusqlite::params![&entry_sq_borrow, org_id, &entry_sealed, act_id],
    );
    let _ = conn.execute_batch("ROLLBACK;");
    assert!(
        sq_borrow.is_err(),
        "SQLite STRICT fin_journal_entry referencing another entry's seal MUST fail CHECK (seal_entry_id = id), got {sq_borrow:?}"
    );

    // 4e. Regression (Major 4): SQLite T11 `ref_jurisdiction` rejects overlapping active versions
    conn.execute(
        "INSERT INTO ref_jurisdiction \
         (id, created_at, valid_from, valid_to, recorded_at, kind, code, path, name_i18n) \
         VALUES ('jur_01J00000000000000000000001', 1000, '2026-01-01', '2026-07-01', 1000, 'country', 'RU', '/RU', '{\"ru\":\"РФ\"}')",
        [],
    )
    .map_err(|e| e.to_string())?;
    let sq_jur_overlap = conn.execute(
        "INSERT INTO ref_jurisdiction \
         (id, created_at, valid_from, valid_to, recorded_at, kind, code, path, name_i18n) \
         VALUES ('jur_01J00000000000000000000002', 1000, '2026-06-01', NULL, 1000, 'country', 'RU', '/RU', '{\"ru\":\"РФ v2\"}')",
        [],
    );
    assert!(
        sq_jur_overlap
            .as_ref()
            .is_err_and(|e| e.to_string().contains("ERR_TEMPORAL_OVERLAP")),
        "SQLite overlapping ref_jurisdiction must fail with ERR_TEMPORAL_OVERLAP, got {sq_jur_overlap:?}"
    );

    // 4f. Regression (Major 5): SQLite `doc_line.qty_scaled11` rejects non-numeric strings, floats, overflow, and embedded NUL-byte suffixes
    conn.execute(
        "INSERT INTO doc_header \
         (id, org_id, created_at, doc_type, draft_revision, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext) \
         VALUES ('doc_01J00000000000000000000001', ?1, 1000, 'INVOICE', 0, 1000, '2026-06-01', 'DRAFT', 'RUB', 0, 0, 'API', '{}')",
        rusqlite::params![org_id],
    )
    .map_err(|e| format!("seed draft doc_header for qty_scaled11 test: {e}"))?;
    for bad_qty in [
        "invalid",
        "",
        "12.34",
        "01",
        "-0",
        "10000000000000000000000000000",
        "1\x00invalid",
        "-1\x00invalid",
        "0\x00invalid",
        "1\x00",
        "\x001",
    ] {
        let bad_res = conn.execute(
            "INSERT INTO doc_line \
             (id, org_id, created_at, document_id, line_no, qty_scaled11, price_minor, amount_minor, tax_amount_minor, ext) \
             VALUES ('dln_01J00000000000000000000001', ?1, 1000, 'doc_01J00000000000000000000001', 1, ?2, 100, 100, 20, '{}')",
            rusqlite::params![org_id, bad_qty],
        );
        assert!(
            bad_res.is_err(),
            "SQLite doc_line.qty_scaled11 MUST reject `{bad_qty:?}`"
        );
    }
    let nul_sql_res = conn.execute(
        "INSERT INTO doc_line \
         (id, org_id, created_at, document_id, line_no, qty_scaled11, price_minor, amount_minor, tax_amount_minor, ext) \
         VALUES ('dln_01J00000000000000000000002', ?1, 1000, 'doc_01J00000000000000000000001', 1, '1' || char(0) || 'invalid', 100, 100, 20, '{}')",
        rusqlite::params![org_id],
    );
    assert!(
        nul_sql_res.is_err(),
        "SQLite doc_line.qty_scaled11 MUST reject SQL `'1' || char(0) || 'invalid'`"
    );
    for (idx, good_qty) in [
        "0",
        "1",
        "100000000000",
        "-500000000000",
        "9999999999999999999999999999",
        "-9999999999999999999999999999",
    ]
    .iter()
    .enumerate()
    {
        let id = format!("dln_01J0000000000000000000001{idx}");
        conn.execute(
            "INSERT INTO doc_line \
             (id, org_id, created_at, document_id, line_no, qty_scaled11, price_minor, amount_minor, tax_amount_minor, ext) \
             VALUES (?1, ?2, 1000, 'doc_01J00000000000000000000001', 1, ?3, 100, 100, 20, '{}')",
            rusqlite::params![&id, org_id, good_qty],
        )
        .map_err(|e| format!("valid qty_scaled11 `{good_qty}` should succeed: {e}"))?;
    }

    rt_pool.close().await;
    wrk_pool.close().await;
    su.close().await;
    Ok(())
}

#[tokio::test]
async fn r1_cmd_receipt_timestamptz_upgrade_to_bigint_and_claim_succeeds() -> Result<(), String> {
    let pg = TestPg19::start("r1rcpt")?;
    let su = connect_raw(&pg.dsn("postgres", "aifina_p22_su_pw"), 8).await?;
    sqlx::raw_sql(AssertSqlSafe(CLUSTER_INIT_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("cluster init: {e}"))?;
    sqlx::raw_sql(
        "ALTER ROLE aifina_migrator   WITH PASSWORD 'aifina_mig_pw'; \
         ALTER ROLE aifina_runtime    WITH PASSWORD 'aifina_rt_pw'; \
         ALTER ROLE aifina_worker     WITH PASSWORD 'aifina_wrk_pw'; \
         ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_pw'; \
         ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rep_pw';",
    )
    .execute(&su)
    .await
    .map_err(|e| format!("role passwords: {e}"))?;
    sqlx::raw_sql(AssertSqlSafe(PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("0002 migration: {e}"))?;

    let ten_id = "ten_01J00000000000000000000031";
    let org_id = "org_01J00000000000000000000031";
    let act_id = "usr_01J00000000000000000000031";
    let legacy_id = "cmd_01J00000000000000000000031";
    let legacy_sha = "a".repeat(64);
    let new_id = "cmd_01J00000000000000000000032";
    let new_sha = "b".repeat(64);

    // 1. Seed organization and an authentic R1 `public.cmd_receipt` table with TIMESTAMPTZ
    //    `created_at`/`updated_at` and INTEGER `status_code`, plus a pre-existing completed row.
    sqlx::query(
        "INSERT INTO public.ref_currency \
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at) \
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000) \
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.core_organization \
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings) \
         VALUES ($1, 1000, 'R1 Upgrade Org', 'RU', 'RUB', 'LEGAL_ENTITY', $2, 1, 'ACTIVE', '{}')",
    )
    .bind(org_id)
    .bind(ten_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::raw_sql(
        "CREATE TABLE public.cmd_receipt (
            id                      TEXT COLLATE \"C\" NOT NULL
                CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
            org_id                  TEXT COLLATE \"C\" NOT NULL,
            command_type            TEXT COLLATE \"C\" NOT NULL,
            idempotency_key         TEXT COLLATE \"C\" NOT NULL,
            payload_sha256          TEXT COLLATE \"C\" NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{64}$'),
            status                  TEXT COLLATE \"C\" NOT NULL
                CHECK (status IN ('IN_PROGRESS', 'COMMITTING', 'AMBIGUOUS', 'COMPLETED')),
            lease_token             TEXT COLLATE \"C\",
            lease_until_epoch_secs  BIGINT,
            status_code             INTEGER,
            result_json             TEXT COLLATE \"C\",
            commit_wal_lsn          TEXT COLLATE \"C\",
            created_at              TIMESTAMPTZ      NOT NULL DEFAULT now(),
            updated_at              TIMESTAMPTZ      NOT NULL DEFAULT now(),
            PRIMARY KEY (org_id, idempotency_key),
            UNIQUE (org_id, id)
        );
        CALL axioma.install_paired_force_rls('public', 'cmd_receipt', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);",
    )
    .execute(&su)
    .await
    .map_err(|e| format!("create legacy R1 cmd_receipt: {e}"))?;

    sqlx::query(
        "INSERT INTO public.cmd_receipt \
         (id, org_id, command_type, idempotency_key, payload_sha256, status, status_code, result_json, created_at, updated_at) \
         VALUES ($1, $2, 'ledger.post', 'r1-existing-key', $3, 'COMPLETED', 201, '{\"ok\":true}', \
                 '2026-06-15 12:34:56.789+00'::timestamptz, '2026-06-15 12:35:00.123+00'::timestamptz)",
    )
    .bind(legacy_id)
    .bind(org_id)
    .bind(&legacy_sha)
    .execute(&su)
    .await
    .map_err(|e| format!("seed R1 receipt row: {e}"))?;

    // 2. Apply revised DATA_PLANE_IDEMPOTENCY_DDL_SQL TWICE (upgrade + idempotency), then 0003 DDL.
    for pass in 1..=2 {
        sqlx::raw_sql(AssertSqlSafe(DATA_PLANE_IDEMPOTENCY_DDL_SQL.to_owned()))
            .execute(&su)
            .await
            .map_err(|e| format!("upgrade pass {pass}: {e}"))?;
    }
    sqlx::raw_sql(AssertSqlSafe(PG19_SDK_BASELINE_TABLES_RLS_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("0003 after R1 upgrade: {e}"))?;

    // 3. Verify column types migrated to BIGINT and existing R1 row epoch-ms preserved accurately.
    let col_types: Vec<(String, String)> = sqlx::query_as(
        "SELECT a.attname, format_type(a.atttypid, a.atttypmod) \
         FROM pg_catalog.pg_attribute a \
         WHERE a.attrelid = 'public.cmd_receipt'::regclass \
           AND a.attname IN ('created_at', 'updated_at', 'status_code') \
           AND a.attnum > 0 AND NOT a.attisdropped \
         ORDER BY a.attname",
    )
    .fetch_all(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        col_types,
        vec![
            ("created_at".to_owned(), "bigint".to_owned()),
            ("status_code".to_owned(), "bigint".to_owned()),
            ("updated_at".to_owned(), "bigint".to_owned()),
        ],
        "upgraded cmd_receipt columns must all be BIGINT"
    );

    let (migrated_created_at, migrated_updated_at): (i64, i64) = sqlx::query_as(
        "SELECT created_at, updated_at FROM public.cmd_receipt WHERE org_id = $1 AND idempotency_key = 'r1-existing-key'",
    )
    .bind(org_id)
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(migrated_created_at, 1_781_526_896_789);
    assert_eq!(migrated_updated_at, 1_781_526_900_123);

    // 4. Verify runtime R2 claim/probe/complete/WAL-LSN flow works seamlessly against upgraded table!
    let rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::HttpOltp,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ctx = TenantPrologueCtx {
        tenant_id: ten_id.to_owned(),
        org_id: org_id.to_owned(),
        actor_id: act_id.to_owned(),
        active_persona: "builtin.owner".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch: 1,
    };

    let mut tx_probe = TenantTx::begin(&rt_pool, TenantTxPrologue::read(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let probed = probe_cmd_receipt_pg19(tx_probe.conn(), org_id, "r1-existing-key", &legacy_sha)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "migrated R1 receipt row must remain readable".to_owned())?;
    tx_probe.commit().await.map_err(|e| e.to_string())?;
    assert_eq!(probed.cmd_receipt_id, legacy_id);
    assert_eq!(probed.status, "COMPLETED");
    assert_eq!(probed.status_code, Some(201));

    let mut tx_claim = TenantTx::begin(&rt_pool, TenantTxPrologue::write(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let claimed = claim_cmd_receipt_pg19(
        tx_claim.conn(),
        new_id,
        org_id,
        "ledger.post",
        "r2-new-key-after-upgrade",
        &new_sha,
        "lease_01J000000000000000000001",
        2_000_000_000,
    )
    .await
    .map_err(|e| format!("R2 claim against upgraded R1 cmd_receipt failed: {e}"))?;
    assert!(claimed.is_new);
    assert_eq!(claimed.cmd_receipt_id, new_id);

    let completed_id = complete_cmd_receipt_cas_pg19(
        tx_claim.conn(),
        org_id,
        "r2-new-key-after-upgrade",
        "lease_01J000000000000000000001",
        201,
        "{\"upgraded\":true}",
    )
    .await
    .map_err(|e| format!("R2 complete against upgraded R1 cmd_receipt failed: {e}"))?;
    assert_eq!(completed_id, new_id);

    let lsn_recorded = record_cmd_receipt_wal_lsn_pg19(
        tx_claim.conn(),
        org_id,
        "r2-new-key-after-upgrade",
        "0/16B3748",
    )
    .await
    .map_err(|e| format!("R2 WAL LSN update against upgraded R1 cmd_receipt failed: {e}"))?;
    assert!(lsn_recorded);
    tx_claim.commit().await.map_err(|e| e.to_string())?;

    rt_pool.close().await;
    su.close().await;
    Ok(())
}
