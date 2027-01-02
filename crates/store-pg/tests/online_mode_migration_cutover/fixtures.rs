//! Shared PG 19 Docker, SQLite STRICT WAL, 10k-row data generator, and live Axum 0.8 fixtures.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession};
use aifina_core::{ActorId, ActorKind, OrgId, PrefixedUlid, SessionId, TenantId};
use aifina_ports::{CommandBus, SemanticQuery};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgSemanticQuery, PlacementRouter,
    apply_control_plane_migrations,
};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

pub(crate) struct TempDirGuard {
    pub(crate) path: PathBuf,
}

impl TempDirGuard {
    pub(crate) fn new(prefix: &str) -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!("aifina-{prefix}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
        Ok(Self { path: dir })
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[path = "../support/pg_databases.rs"]
mod pg_databases;
pub(crate) use pg_databases::TestDatabases;

impl TestDatabases {
    pub(crate) async fn migration(
        src: &'static str,
        dst: Option<&'static str>,
    ) -> Result<Self, String> {
        Self::create("online-migration", src, dst, apply_dp_ddl).await
    }

    pub(crate) async fn pool(
        &self,
        db: &str,
        profile: aifina_store_pg::PoolProfile,
        max_connections: u32,
    ) -> Result<PgPool, String> {
        use aifina_store_pg::{DataPlanePoolFactory, PoolFactoryConfig, PoolProfile};
        let password = match profile {
            PoolProfile::HttpOltp | PoolProfile::ReadOnlyStandby => "aifina_rt_pw",
            PoolProfile::BackgroundWorker => "aifina_wrk_pw",
            PoolProfile::ControlPlaneRuntime => "aifina_cp_pw",
            PoolProfile::DirectMigrator => "aifina_mig_pw",
        };
        DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: self.dsn(
                db,
                aifina_store_pg::pool_factory::aifina_pg_roles().expected_role(profile),
                password,
            ),
            profile,
            max_connections,
            acquire_timeout_ms: 5_000,
            enable_migrations: false,
        })
        .await
        .map_err(|e| e.to_string())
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

pub(crate) async fn bootstrap_source(pg: &TestDatabases) -> Result<PgPool, String> {
    let su_src = pg.superuser(pg.src_db).await?;
    apply_control_plane_migrations(&su_src)
        .await
        .map_err(|e| e.to_string())?;
    Ok(su_src)
}

pub(crate) async fn bootstrap_pg_src_and_dst(
    pg: &TestDatabases,
    dst_db: &str,
) -> Result<(PgPool, PgPool), String> {
    let su_src = bootstrap_source(pg).await?;
    let su_dst = pg.superuser(dst_db).await?;
    Ok((su_src, su_dst))
}

use crate::support::metadata_database as database;
use database::apply_dp_ddl;
pub(crate) use database::seed_pg_org_and_accounts;

pub(crate) async fn seed_pg_10k_or_n_rows(
    su: &PgPool,
    org_id: &str,
    actor_id: &str,
    doc_count: usize,
) -> Result<(), String> {
    let mut tx = su.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SELECT set_config('axioma.org_id',$1,true),set_config('axioma.placement_epoch',placement_epoch::text,true),set_config('axioma.actor_id',$2,true),set_config('app.read_sensitive','true',true) FROM core_organization WHERE id=$1")
        .bind(org_id).bind(actor_id).execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    let mut doc_ids = Vec::with_capacity(doc_count);
    for _ in 0..doc_count {
        doc_ids.push(
            PrefixedUlid::generate("doc")
                .map_err(|e| e.to_string())?
                .to_string(),
        );
    }
    for chunk in doc_ids.chunks(500) {
        sqlx::query(
            "INSERT INTO public.doc_header
             (id, org_id, created_at, doc_type, draft_revision, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
             SELECT d, $1, 1000, 'INVOICE', 0, 20260601, '2026-06-01', 'DRAFT', 'USD', 10000, 0, 'API', '{}'
             FROM UNNEST($2::text[]) AS d ON CONFLICT DO NOTHING",
        ).bind(org_id).bind(chunk).execute(&mut *tx).await.map_err(|e| e.to_string())?;
    }
    use aifina_testkit::journal_fixture::{
        CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
    };
    let entry = aifina_core::JournalEntryId::generate();
    let mut fixture = JournalFixture::new(
        org_id,
        actor_id,
        entry.as_str(),
        "2026-06-01",
        CASH_VERSION,
        RECEIVABLE_VERSION,
    );
    fixture.amount = 50_000;
    fixture.currency = "USD";
    let statements =
        cash_and_receivable_accounts(org_id, fixture.currency) + &fixture.sql()?.complete();
    sqlx::raw_sql(AssertSqlSafe(statements))
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("seed posted journal: {e}"))?;
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}

#[path = "../support/online_placement.rs"]
mod online_placement;
pub(crate) use online_placement::{bootstrap_sqlite_p23_encrypted, register_cp_org_placement};

pub(crate) fn bootstrap_sqlite_p23(
    path: &Path,
    ten_id: &str,
    org_id: &str,
    epoch: i64,
    fence_state: &str,
    write_fenced: bool,
) -> Result<(), String> {
    let mut conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")
        .map_err(|e| e.to_string())?;
    online_placement::init_sqlite_p23_conn(
        &mut conn,
        ten_id,
        org_id,
        epoch,
        fence_state,
        write_fenced,
    )
}

pub(crate) async fn start_live_http(
    router: Arc<PlacementRouter>,
    ten_id: TenantId,
    org_id: OrgId,
    act_id: ActorId,
    cas_root: &Path,
) -> Result<
    (
        SocketAddr,
        String,
        CancellationToken,
        tokio::task::JoinHandle<()>,
    ),
    String,
> {
    let (addr, mut bearers, token, h) =
        start_live_http_multi(router, vec![(ten_id, org_id, act_id)], cas_root).await?;
    Ok((addr, bearers.remove(0), token, h))
}

pub(crate) async fn start_live_http_multi(
    router: Arc<PlacementRouter>,
    sessions: Vec<(TenantId, OrgId, ActorId)>,
    cas_root: &Path,
) -> Result<
    (
        SocketAddr,
        Vec<String>,
        CancellationToken,
        tokio::task::JoinHandle<()>,
    ),
    String,
> {
    let admission = Arc::new(PerOrgTokenBucket::new());
    let bus: Arc<dyn CommandBus> = Arc::new(PgCommandBus::new_pre_admitted(
        Arc::clone(&router),
        Arc::clone(&admission),
    ));
    let query: Arc<dyn SemanticQuery> = Arc::new(PgSemanticQuery::new(Arc::clone(&router)));
    let token = CancellationToken::new();
    let mut state = ApiState::with_pg_components(
        ApiConfig::default(),
        router.clone(),
        admission,
        bus,
        query,
        token.clone(),
    );
    state.set_cas_store(Arc::new(aifina_store_pg::ResumableCasStore::new(cas_root)?));
    let mut bearers = Vec::with_capacity(sessions.len());
    for (ten_id, org_id, act_id) in sessions {
        let bearer = format!("tok_{}", org_id.as_str());
        state
            .authz
            .grant_role(
                aifina_authz::UserRoleAssignment {
                    id: format!("asn_mig_{}", org_id.as_str()),
                    org_id: org_id.clone(),
                    user_id: act_id.to_string(),
                    role_id: "builtin.chief_accountant".to_owned(),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "cutover_e2e".to_owned(),
                },
                aifina_authz::SodGovernanceMode::SoloFasttrack,
            )
            .map_err(|e| e.to_string())?;
        crate::jwt_harness::on(&state).reg(
            bearer.clone(),
            BearerSession {
                tenant_id: ten_id,
                org_id,
                actor_id: act_id,
                actor_kind: ActorKind::Human,
                session_id: SessionId::generate(),
                active_role_id: "chief_accountant".to_owned(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".to_owned(),
                read_sensitive: false,
            },
        );
        bearers.push(bearer);
    }
    let state = Arc::new(state);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = crate::seated_http::router(state, router);
    let stop = token.clone();
    let h = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { stop.cancelled().await })
            .await;
    });
    Ok((addr, bearers, token, h))
}

pub(crate) async fn send_http_req(
    addr: SocketAddr,
    method: Method,
    path: &str,
    bearer: &str,
    headers: &[(&str, &str)],
    body_bytes: Vec<u8>,
) -> Result<(StatusCode, Value), String> {
    let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("Host", addr.to_string())
        .header("Authorization", format!("Bearer {bearer}"));
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req = b
        .body(Full::new(Bytes::from(body_bytes)))
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let val = serde_json::from_slice::<Value>(&bytes)
        .unwrap_or_else(|_| json!({ "rawLen": bytes.len() }));
    Ok((status, val))
}
