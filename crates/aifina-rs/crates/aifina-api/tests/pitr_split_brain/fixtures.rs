//! Shared PG 19 + mock external gateway + Axum 0.8 + `HumanActorProof` fixtures for PITR split-brain tests.

use std::collections::BTreeMap;
use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::process::Command;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{ActorId, ActorKind, OrgId, SessionId, TenantId};
use aifina_ports::{BoxFuture, CommandBus, HumanActorProof, SemanticQuery};
use aifina_store_pg::{
    CpRuntimeAuthorityIssuer, DATA_PLANE_IDEMPOTENCY_DDL_SQL, ExternalEffectGatewayPort,
    ExternalEffectSendRequest, ExternalGatewayOutcome, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    PG19_SDK_BASELINE_TABLES_RLS_SQL, PerOrgTokenBucket, PgCommandBus, PgSemanticQuery,
    PlacementRouter, ResumableCasStore, apply_control_plane_migrations,
    apply_data_plane_p23_migrations,
};
use ed25519_dalek::{SigningKey, VerifyingKey};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

pub(crate) const CLUSTER_INIT_SQL: &str =
    include_str!("../../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");

pub(crate) struct TestPg19 {
    container: String,
    port: u16,
    pub(crate) db: String,
}

impl TestPg19 {
    pub(crate) fn start(tag: &str) -> Result<Self, String> {
        let l = StdTcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = l.local_addr().map_err(|e| e.to_string())?.port();
        drop(l);
        let container = format!("aifina-pitr-{tag}-{}-{port}", std::process::id());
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
                "POSTGRES_PASSWORD=aifina_pitr_su_pw",
                "-e",
                "POSTGRES_DB=aifina_pitr_db",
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
                    "PGPASSWORD=aifina_pitr_su_pw",
                    &container,
                    "psql",
                    "-h",
                    "127.0.0.1",
                    "-U",
                    "postgres",
                    "-d",
                    "aifina_pitr_db",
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
                return Err("timed out waiting for pg19".to_owned());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(Self {
            container,
            port,
            db: "aifina_pitr_db".to_owned(),
        })
    }

    pub(crate) fn dsn(&self, user: &str, pw: &str) -> String {
        format!("postgres://{user}:{pw}@127.0.0.1:{}/{}", self.port, self.db)
    }

    pub(crate) fn dsn_for_db(&self, db: &str, user: &str, pw: &str) -> String {
        format!("postgres://{user}:{pw}@127.0.0.1:{}/{db}", self.port)
    }
}

impl Drop for TestPg19 {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.container])
            .output();
    }
}

pub(crate) async fn connect_raw(dsn: &str, max_conns: u32) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    PgPoolOptions::new()
        .max_connections(max_conns)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn bootstrap_pg_authority(pg: &TestPg19) -> Result<PgPool, String> {
    let su = connect_raw(&pg.dsn("postgres", "aifina_pitr_su_pw"), 8).await?;
    sqlx::raw_sql(AssertSqlSafe(CLUSTER_INIT_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(
        "ALTER ROLE aifina_migrator   WITH PASSWORD 'aifina_mig_pw'; \
         ALTER ROLE aifina_runtime    WITH PASSWORD 'aifina_rt_pw'; \
         ALTER ROLE aifina_worker     WITH PASSWORD 'aifina_wrk_pw'; \
         ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_pw'; \
         ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rep_pw';",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    apply_control_plane_migrations(&su)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(PG19_SDK_BASELINE_TABLES_RLS_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(DATA_PLANE_IDEMPOTENCY_DDL_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    apply_data_plane_p23_migrations(&su)
        .await
        .map_err(|e| e.to_string())?;
    Ok(su)
}

pub(crate) async fn bootstrap_pg_second_pod_db(
    pg: &TestPg19,
    su_main: &PgPool,
    pod2_db: &str,
) -> Result<PgPool, String> {
    sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE {pod2_db};")))
        .execute(su_main)
        .await
        .map_err(|e| e.to_string())?;
    let su2 = connect_raw(&pg.dsn_for_db(pod2_db, "postgres", "aifina_pitr_su_pw"), 8).await?;
    sqlx::raw_sql(AssertSqlSafe(CLUSTER_INIT_SQL.to_owned()))
        .execute(&su2)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned()))
        .execute(&su2)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(PG19_SDK_BASELINE_TABLES_RLS_SQL.to_owned()))
        .execute(&su2)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(DATA_PLANE_IDEMPOTENCY_DDL_SQL.to_owned()))
        .execute(&su2)
        .await
        .map_err(|e| e.to_string())?;
    apply_data_plane_p23_migrations(&su2)
        .await
        .map_err(|e| e.to_string())?;
    Ok(su2)
}

#[derive(Default)]
pub(crate) struct MockExternalGateway {
    pub(crate) sent_keys: Mutex<Vec<String>>,
    pub(crate) receipts: Mutex<BTreeMap<String, String>>,
    pub(crate) next_ambiguous: AtomicBool,
    pub(crate) ambiguous_has_receipt: AtomicBool,
}

impl ExternalEffectGatewayPort for MockExternalGateway {
    fn send_effect<'a>(
        &'a self,
        idempotency_key: &'a str,
        req: &'a ExternalEffectSendRequest,
    ) -> BoxFuture<'a, ExternalGatewayOutcome> {
        let key = idempotency_key.to_owned();
        let cmd = req.cmd_id.clone();
        Box::pin(async move {
            if let Ok(mut g) = self.sent_keys.lock() {
                g.push(key.clone());
            }
            if self.next_ambiguous.swap(false, Ordering::SeqCst) {
                if self.ambiguous_has_receipt.load(Ordering::SeqCst)
                    && let Ok(mut rm) = self.receipts.lock()
                {
                    rm.insert(key, format!("rcpt_amb_{cmd}"));
                }
                return ExternalGatewayOutcome::Ambiguous {
                    reason: "simulated TCP timeout".to_owned(),
                };
            }
            let r = format!("rcpt_{cmd}");
            if let Ok(mut rm) = self.receipts.lock() {
                rm.insert(key, r.clone());
            }
            ExternalGatewayOutcome::Confirmed {
                external_receipt_ref: r,
            }
        })
    }

    fn query_receipt<'a>(
        &'a self,
        idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        let key = idempotency_key.to_owned();
        Box::pin(async move {
            let g = self.receipts.lock().map_err(|_| "poisoned".to_owned())?;
            Ok(g.get(&key).cloned())
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn setup_http_with_authority(
    cp_pool: PgPool,
    rw_pool: PgPool,
    mig_pool: PgPool,
    ten: TenantId,
    org: OrgId,
    act: ActorId,
    ses: SessionId,
    gw: Arc<MockExternalGateway>,
    owner_vk: VerifyingKey,
    issuer_sk: &SigningKey,
) -> Result<
    (
        Arc<ApiState>,
        SocketAddr,
        String,
        String,
        CancellationToken,
        tokio::task::JoinHandle<()>,
    ),
    String,
> {
    let router = Arc::new(PlacementRouter::with_control_plane(cp_pool.clone()));
    router.register_pod_pools("pod_1", rw_pool.clone(), rw_pool);
    router.register_pod_migrator_pool("pod_1", mig_pool);
    let admission = Arc::new(PerOrgTokenBucket::new());
    let bus: Arc<dyn CommandBus> = Arc::new(PgCommandBus::new_pre_admitted(
        Arc::clone(&router),
        Arc::clone(&admission),
    ));
    let query: Arc<dyn SemanticQuery> = Arc::new(PgSemanticQuery::new(Arc::clone(&router)));
    let token = CancellationToken::new();
    let mut state = ApiState::with_pg_components(
        ApiConfig::default(),
        router,
        admission,
        bus,
        query,
        token.clone(),
    );
    let cas_dir = std::env::temp_dir().join(format!("aifina-pitr-cas-{}", std::process::id()));
    state.set_cas_store(Arc::new(ResumableCasStore::new(cas_dir)?));

    let mut trusted = BTreeMap::new();
    trusted.insert("kid_1".to_owned(), issuer_sk.verifying_key());
    let issuer = Arc::new(CpRuntimeAuthorityIssuer::new(
        cp_pool,
        "kid_1",
        SigningKey::from_bytes(&issuer_sk.to_bytes()),
        trusted.clone(),
    ));
    state.configure_authority_guard(issuer, gw, owner_vk, trusted);

    let bearer = format!("tok_pitr_{}", org.as_str());
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: format!("asn_pitr_{}", org.as_str()),
                org_id: org.clone(),
                user_id: act.to_string(),
                role_id: "builtin.chief_accountant".to_owned(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".to_owned(),
                grant_reason: "pitr_e2e".to_owned(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    state.register_bearer_session(
        bearer.clone(),
        BearerSession {
            tenant_id: ten,
            org_id: org,
            actor_id: act.clone(),
            actor_kind: ActorKind::Human,
            session_id: ses.clone(),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
        },
    );
    let proof_tok = "hap_owner_recovery_1";
    let now_s = jiff::Timestamp::now().as_second();
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: act,
        session_id: ses,
        proof_token: proof_tok.to_owned(),
        issued_at_epoch_seconds: now_s - 5,
        max_age_seconds: 240,
    });

    let state = Arc::new(state);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = build_router(Arc::clone(&state));
    let stop = token.clone();
    let h = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { stop.cancelled().await })
            .await;
    });
    Ok((state, addr, bearer, proof_tok.to_owned(), token, h))
}

pub(crate) async fn send_http(
    addr: SocketAddr,
    method: Method,
    path: &str,
    bearer: &str,
    headers: &[(&str, &str)],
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
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("Host", addr.to_string())
        .header("Authorization", format!("Bearer {bearer}"))
        .header("Content-Type", "application/json");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req = b
        .body(Full::new(Bytes::from(payload)))
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let val = serde_json::from_slice::<Value>(&bytes).unwrap_or_else(|_| json!({}));
    Ok((status, val))
}
