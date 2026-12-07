//! Shared PG 19 Docker, SQLite STRICT WAL, 10k-row data generator, and live Axum 0.8 fixtures.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router};
use aifina_core::{ActorId, ActorKind, OrgId, PrefixedUlid, SessionId, TenantId};
use aifina_ports::{CommandBus, SemanticQuery};
use aifina_schema_gen::{baseline_table_specs, compile_all_sqlite_migration};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgSemanticQuery, PlacementRouter,
    apply_control_plane_migrations,
};
use aifina_store_sqlite::SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL;
use aifina_store_sqlite::migration_cdc::seed_sqlite_org_authority_and_epoch;
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SyncProfile, open_hardened_connection,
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
use zeroize::Zeroizing;

pub(crate) const CLUSTER_INIT_SQL: &str =
    include_str!("../../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");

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

pub(crate) use aifina_testkit::TestPg19;

pub(crate) async fn connect_raw(dsn: &str, max_conns: u32) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    PgPoolOptions::new()
        .max_connections(max_conns)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn bootstrap_pg_src_and_dst(
    pg: &TestPg19,
    dst_db: &str,
) -> Result<(PgPool, PgPool), String> {
    let su_src = connect_raw(&pg.dsn(&pg.src_db, "postgres", "aifina_p23_su_pw"), 8).await?;
    sqlx::raw_sql(AssertSqlSafe(CLUSTER_INIT_SQL.to_owned()))
        .execute(&su_src)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(
        "ALTER ROLE aifina_migrator   WITH PASSWORD 'aifina_mig_pw'; \
         ALTER ROLE aifina_runtime    WITH PASSWORD 'aifina_rt_pw'; \
         ALTER ROLE aifina_worker     WITH PASSWORD 'aifina_wrk_pw'; \
         ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_pw'; \
         ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rep_pw';",
    )
    .execute(&su_src)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE {dst_db};")))
        .execute(&su_src)
        .await
        .map_err(|e| e.to_string())?;

    for (idx, su) in [&su_src].into_iter().enumerate() {
        let _ = idx;
        apply_dp_ddl(su).await?;
        apply_control_plane_migrations(su)
            .await
            .map_err(|e| e.to_string())?;
    }
    let su_dst = connect_raw(&pg.dsn(dst_db, "postgres", "aifina_p23_su_pw"), 8).await?;
    sqlx::raw_sql(AssertSqlSafe(CLUSTER_INIT_SQL.to_owned()))
        .execute(&su_dst)
        .await
        .map_err(|e| e.to_string())?;
    apply_dp_ddl(&su_dst).await?;
    Ok((su_src, su_dst))
}

#[path = "../support/metadata_database.rs"]
mod database;
use database::apply_dp_ddl;
pub(crate) use database::seed_pg_org_and_accounts;

pub(crate) async fn seed_pg_10k_or_n_rows(
    su: &PgPool,
    org_id: &str,
    actor_id: &str,
    doc_count: usize,
) -> Result<(), String> {
    let mut tx = su.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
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
    let jrn_id = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    let l1 = PrefixedUlid::generate("jln")
        .map_err(|e| e.to_string())?
        .to_string();
    let l2 = PrefixedUlid::generate("jln")
        .map_err(|e| e.to_string())?
        .to_string();
    sqlx::query(
        "INSERT INTO public.fin_account_version
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at)
         VALUES
         ('acv_01J00000000000000000000051', $1, 1000, 'acc_01J00000000000000000000051', '51', 'balance', 'active', TRUE, '{\"en\":\"Cash\"}', '/', '2026-01-01', 1000),
         ('acv_01J00000000000000000000062', $1, 1000, 'acc_01J00000000000000000000062', '62', 'balance', 'active_passive', TRUE, '{\"en\":\"AR\"}', '/', '2026-01-01', 1000)
         ON CONFLICT (org_id, id) DO NOTHING",
    )
    .bind(org_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_journal_entry
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency)
         VALUES ($1, $2, 1000, $1, 'IFRS', '2026-06-01', '2026-06', 1000, 'Balanced Seed', 'regular', FALSE, $3, 'USD')",
    ).bind(&jrn_id).bind(org_id).bind(actor_id).execute(&mut *tx).await.map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_journal_line
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, is_red_storno, is_sensitive_entry)
         VALUES
         ($1, $3, 1000, $4, 'IFRS', 1, 'debit',  'acv_01J00000000000000000000051', 50000, 'USD', 50000, 0, FALSE, FALSE),
         ($2, $3, 1000, $4, 'IFRS', 2, 'credit', 'acv_01J00000000000000000000062', 50000, 'USD', 50000, 0, FALSE, FALSE)",
    ).bind(&l1).bind(&l2).bind(org_id).bind(&jrn_id).execute(&mut *tx).await.map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO public.fin_entry_seal (org_id, entry_id, sealed_at, sealed_by) VALUES ($1, $2, 1000, $3)")
        .bind(org_id).bind(&jrn_id).bind(actor_id).execute(&mut *tx).await.map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn init_sqlite_p23_conn(
    conn: &rusqlite::Connection,
    ten_id: &str,
    org_id: &str,
    epoch: i64,
    fence_state: &str,
    write_fenced: bool,
) -> Result<(), String> {
    let base_sql =
        compile_all_sqlite_migration(&baseline_table_specs()).map_err(|e| e.to_string())?;
    conn.execute_batch(&base_sql).map_err(|e| e.to_string())?;
    conn.execute_batch(SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL)
        .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO core_organization
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
         VALUES (?1, 1000, 'Org SQLite', 'ZZ', 'USD', 'LEGAL_ENTITY', ?2, ?3, 'ACTIVE', '{}')
         ON CONFLICT (id) DO UPDATE SET placement_epoch = excluded.placement_epoch, write_fence_state = 'ACTIVE'",
        rusqlite::params![org_id, ten_id, epoch],
    ).map_err(|e| e.to_string())?;
    seed_sqlite_org_authority_and_epoch(
        conn,
        org_id,
        epoch,
        &format!("lin_orig_{org_id}"),
        &format!("lin_orig_{org_id}"),
        1,
        1000,
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO sys_tenant_sync_seq (org_id, last_commit_seq) VALUES (?1, 0)",
        rusqlite::params![org_id],
    )
    .map_err(|e| e.to_string())?;
    if !write_fenced {
        conn.execute(
            "INSERT OR IGNORE INTO fin_account_version
             (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at)
             VALUES
             ('acv_01J00000000000000000000051', ?1, 1000, 'acc_01J00000000000000000000051', '51', 'balance', 'active', 1, '{\"en\":\"Cash\"}', '/', '2026-01-01', 1000),
             ('acv_01J00000000000000000000062', ?1, 1000, 'acc_01J00000000000000000000062', '62', 'balance', 'active_passive', 1, '{\"en\":\"AR\"}', '/', '2026-01-01', 1000)",
            rusqlite::params![org_id],
        )
        .map_err(|e| e.to_string())?;
    }
    conn.execute(
        "UPDATE core_organization SET write_fence_state = ?2 WHERE id = ?1",
        rusqlite::params![org_id, fence_state],
    )
    .map_err(|e| e.to_string())?;
    if write_fenced {
        conn.execute(
            "UPDATE sys_org_local_epoch SET write_fenced = 1, effect_admission_open = 0 WHERE org_id = ?1",
            rusqlite::params![org_id],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(crate) fn bootstrap_sqlite_p23(
    path: &Path,
    ten_id: &str,
    org_id: &str,
    epoch: i64,
    fence_state: &str,
    write_fenced: bool,
) -> Result<(), String> {
    let conn = rusqlite::Connection::open(path).map_err(|e| e.to_string())?;
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")
        .map_err(|e| e.to_string())?;
    init_sqlite_p23_conn(&conn, ten_id, org_id, epoch, fence_state, write_fenced)
}

pub(crate) fn bootstrap_sqlite_p23_encrypted(
    path: &Path,
    dek: &Zeroizing<[u8; 32]>,
    ten_id: &str,
    org_id: &str,
    epoch: i64,
    fence_state: &str,
    write_fenced: bool,
) -> Result<(), String> {
    let (conn, _guard) = open_hardened_connection(
        path,
        dek,
        false,
        SyncProfile::StrictPowerLoss,
        DeviceProfile::Desktop,
    )
    .map_err(|e| format!("open encrypted bootstrap: {e}"))?;
    init_sqlite_p23_conn(&conn, ten_id, org_id, epoch, fence_state, write_fenced)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn register_cp_org_placement(
    cp_pool: &PgPool,
    ten_id: &str,
    org_id: &str,
    pod_a: &str,
    db_a: &str,
    pod_b: &str,
    db_b: &str,
    epoch: i64,
) -> Result<(), String> {
    sqlx::query("INSERT INTO aifina_cp.cp_tenant_account (id, owner_identity_id, display_name, tier_plan) VALUES ($1, 'usr_owner', 'Tenant', 'PRO') ON CONFLICT (id) DO NOTHING")
        .bind(ten_id).execute(cp_pool).await.map_err(|e| e.to_string())?;
    for (pod, db, tier) in [(pod_a, db_a, "SHARED_POD"), (pod_b, db_b, "DEDICATED_DB")] {
        sqlx::query(
            "INSERT INTO aifina_cp.cp_pod_catalog (pod_id, tier_kind, odyssey_rw_endpoint, odyssey_ro_endpoint, direct_pg_migrator_dsn_ref, capacity_max_orgs, status)
             VALUES ($1, $2, '127.0.0.1:6432', '127.0.0.1:6433', $3, 100, 'ONLINE_ACCEPTING') ON CONFLICT (pod_id) DO NOTHING",
        ).bind(pod).bind(tier).bind(db).execute(cp_pool).await.map_err(|e| e.to_string())?;
    }
    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank, placement_epoch, freeze_state)
         VALUES ($1, $2, $3, $4, 1, 1, $5, 'ACTIVE')
         ON CONFLICT (org_id) DO NOTHING",
    ).bind(org_id).bind(ten_id).bind(pod_a).bind(db_a).bind(epoch).execute(cp_pool).await.map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_runtime_authority_ledger (org_id, pod_id, placement_epoch, origin_lineage_id, active_writer_lineage_id, expected_writer_epoch, high_water_hlc)
         VALUES ($1, $2, $3, $4, $4, 1, '0') ON CONFLICT (org_id) DO NOTHING",
    ).bind(org_id).bind(pod_a).bind(epoch).bind(format!("lin_orig_{org_id}")).execute(cp_pool).await.map_err(|e| e.to_string())?;
    Ok(())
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
        router,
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
        state.register_bearer_session(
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
    let app = build_router(state);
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
