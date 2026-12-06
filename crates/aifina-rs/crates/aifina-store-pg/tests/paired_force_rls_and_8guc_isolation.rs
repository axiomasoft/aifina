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
    t07_safe_chunk_rows,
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
                    &container,
                    "psql",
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
    sqlx::raw_sql(AssertSqlSafe(DATA_PLANE_IDEMPOTENCY_DDL_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("dp idemp ddl: {e}"))?;
    sqlx::raw_sql(AssertSqlSafe(PG19_SDK_BASELINE_TABLES_RLS_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("0003 migration: {e}"))?;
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
         ('art_01J00000000000000000000011', $1, 1000, 'Alpha Plain', 'alpha plain', TRUE, '/', FALSE, 'PNL_EXP', 'FULL'), \
         ('art_01J00000000000000000000012', $1, 1000, 'Alpha Secret', 'alpha secret', TRUE, '/', TRUE,  'PNL_EXP', 'FULL'), \
         ('art_01J00000000000000000000013', $2, 1000, 'Beta Plain',  'beta plain',  TRUE, '/', FALSE, 'PNL_EXP', 'FULL')",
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
            active_role_id: "builtin.owner".to_owned(),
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

    // 2. Launch 64 concurrent live HTTP flows mixing reads, valid writes, intentional rollbacks,
    //    cross-org write attacks (403 aifina.security.rls_violation), and statement_timeout aborts!
    let mut handles = Vec::with_capacity(64);
    for idx in 0..64usize {
        let org_a_str = org_alpha.to_string();
        let org_b_str = org_beta.to_string();
        handles.push(tokio::spawn(async move {
            match idx % 4 {
                0 => {
                    // Org_Alpha read (Dir_1 only, read_sensitive = false): MUST see 0 Beta rows, 0 Dir_2, 0 Secret!
                    let (st, val) = send_http(
                        addr,
                        Method::GET,
                        "/api/v1/tenancy/rls-probe",
                        "tok_alpha_dir1_plain",
                        None,
                        None,
                    )
                    .await?;
                    assert_eq!(st, StatusCode::OK, "flow {idx} alpha read failed: {val}");
                    let probe = &val["data"]["rlsProbe"];
                    assert_eq!(probe["observedGucOrgId"].as_str(), Some(org_a_str.as_str()));
                    let dirs = probe["directions"].as_array().ok_or("missing directions")?;
                    assert_eq!(dirs.len(), 1, "Alpha dir1 session must see only Dir_1");
                    assert_eq!(dirs[0]["id"].as_str(), Some(dir_1));
                    let arts = probe["articles"].as_array().ok_or("missing articles")?;
                    assert!(
                        arts.iter()
                            .all(|a| a["orgId"].as_str() == Some(org_a_str.as_str())
                                && a["isSensitive"].as_bool() == Some(false)),
                        "Alpha non-sensitive session leaked foreign or sensitive article: {arts:?}"
                    );
                }
                1 => {
                    // Org_Beta read: MUST see 0 Alpha rows!
                    let (st, val) = send_http(
                        addr,
                        Method::GET,
                        "/api/v1/tenancy/rls-probe",
                        "tok_beta_full",
                        None,
                        None,
                    )
                    .await?;
                    assert_eq!(st, StatusCode::OK, "flow {idx} beta read failed: {val}");
                    let probe = &val["data"]["rlsProbe"];
                    assert_eq!(probe["observedGucOrgId"].as_str(), Some(org_b_str.as_str()));
                    let arts = probe["articles"].as_array().ok_or("missing articles")?;
                    assert!(
                        arts.iter()
                            .all(|a| a["orgId"].as_str() == Some(org_b_str.as_str())),
                        "Beta session leaked Alpha article: {arts:?}"
                    );
                }
                2 => {
                    // Intentional mid-stream ROLLBACK or statement_timeout abort
                    let ik = format!("p22_flow_abort_key_{idx:04}_01234567");
                    let body = if idx % 8 == 2 {
                        json!({ "simulateTimeoutMs": 120, "name": "TimeoutProbe" })
                    } else {
                        json!({ "simulateRollback": true, "name": "RollbackProbe" })
                    };
                    let (st, _val) = send_http(
                        addr,
                        Method::POST,
                        "/api/v1/tenancy/rls-probe",
                        "tok_alpha_dir1_plain",
                        Some(&ik),
                        Some(body),
                    )
                    .await?;
                    assert!(st.is_server_error() || st == StatusCode::GATEWAY_TIMEOUT);
                }
                _ => {
                    // Cross-org write attack from Alpha targeting Beta -> MUST be rejected with 403 rls_violation!
                    let ik = format!("p22_flow_xorg_key_{idx:04}_01234567");
                    let (st, val) = send_http(
                        addr,
                        Method::POST,
                        "/api/v1/tenancy/rls-probe",
                        "tok_alpha_dir1_plain",
                        Some(&ik),
                        Some(json!({ "targetEntityId": org_b_str, "name": "EvilCrossOrg" })),
                    )
                    .await?;
                    assert_eq!(
                        st,
                        StatusCode::FORBIDDEN,
                        "cross-org write must be rejected with 403: {val}"
                    );
                    assert_eq!(val["code"].as_str(), Some("aifina.security.rls_violation"));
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

    // 3. T12 `fin_entry_seal` DEFERRABLE INITIALLY DEFERRED FK parity in PG 19:
    //    Unsealed `fin_journal_entry` inserts fine inside tx, then FAILS ON COMMIT (23503)!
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

    // 4. SQLite 3.54+ STRICT parity (`T01`, `T12`, WORM) using generated schema from `aifina-schema-gen`!
    let sqlite_sql =
        compile_all_sqlite_migration(&baseline_table_specs()).map_err(|e| e.to_string())?;
    let conn = rusqlite::Connection::open_in_memory().map_err(|e| e.to_string())?;
    conn.execute_batch(&sqlite_sql).map_err(|e| e.to_string())?;

    // Unsealed fin_journal_entry in SQLite STRICT MUST fail at COMMIT via DEFERRABLE FK!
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

    // Sealed entry commits cleanly in SQLite STRICT, and subsequent UPDATE/DELETE fails with ERR_WORM_IMMUTABLE!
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
        "INSERT INTO fin_entry_seal (org_id, entry_id, sealed_at, sealed_by) VALUES (?1, ?2, 1000, ?3)",
        rusqlite::params![org_id, &entry_sealed, act_id],
    )
    .map_err(|e| e.to_string())?;
    conn.execute_batch("COMMIT;").map_err(|e| e.to_string())?;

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

    rt_pool.close().await;
    wrk_pool.close().await;
    su.close().await;
    Ok(())
}
