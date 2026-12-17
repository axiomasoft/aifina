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

#[path = "support/jwt_harness.rs"]
mod jwt_harness;
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::Command;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use aifina_api::{ApiConfig, ApiState, BearerSession, KillSwitchSnapshot, PgServerConfig};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PrefixedUlid, ProblemDetails, SessionId,
    TenantCtx, TenantId,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, OutboxEvent, SemanticQuery,
};
use aifina_store_pg::control_plane::{
    PodCatalogEntry, PodStatus, PodTierKind, TenantAccountRecord, TenantPodRepo,
    apply_control_plane_migrations, apply_data_plane_p23_migrations,
};
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, DataPlanePoolFactory, HARD_MAX_CONCURRENT_OLTP_PER_ORG,
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL, PerOrgTokenBucket,
    PgCommandBus, PgSemanticQuery, PlacementFreezeState, PlacementRouter, PodRoute,
    PoolFactoryConfig, PoolProfile, TenantPrologueCtx, batch_insert_outbox_chunked_on_worker,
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

const ODYSSEY_CONF: &str = include_str!("../../../infra/odyssey/odyssey.conf");
const COMPOSE_YML: &str = include_str!("../../../infra/pg19/docker-compose.tiered-pg19.yml");

#[path = "placement_router_and_noisy_neighbor_e2e/admission.rs"]
mod admission;
#[path = "placement_router_and_noisy_neighbor_e2e/command_bus.rs"]
mod command_bus;
#[path = "placement_router_and_noisy_neighbor_e2e/configuration.rs"]
mod configuration;
#[path = "placement_router_and_noisy_neighbor_e2e/database.rs"]
mod database;
#[path = "placement_router_and_noisy_neighbor_e2e/receipts.rs"]
mod receipts;
#[path = "placement_router_and_noisy_neighbor_e2e/replica_fallback.rs"]
mod replica_fallback;
#[path = "placement_router_and_noisy_neighbor_e2e/replication_docker.rs"]
mod replication_docker;
#[path = "placement_router_and_noisy_neighbor_e2e/server.rs"]
mod server;

struct Organization {
    tenant: TenantId,
    org: OrgId,
    actor: ActorId,
    session: SessionId,
}

impl Organization {
    fn new(suffix: &str) -> Result<Self, String> {
        Ok(Self {
            tenant: TenantId::parse(&format!("ten_{suffix}")).map_err(|e| e.to_string())?,
            org: OrgId::parse(&format!("org_{suffix}")).map_err(|e| e.to_string())?,
            actor: ActorId::parse(&format!("usr_{suffix}")).map_err(|e| e.to_string())?,
            session: SessionId::parse(&format!("ses_{suffix}")).map_err(|e| e.to_string())?,
        })
    }
}

struct Tenants {
    a: Organization,
    b: Organization,
    c: Organization,
}

const POD_ID: &str = "pod_shared_01";
struct Database {
    pg: Pg19PrimaryStandbyDocker,
    primary: PgPool,
    standby: PgPool,
}
struct Server {
    config: PgServerConfig,
    state: Arc<ApiState>,
    addr: SocketAddr,
    rw_pool: PgPool,
    ro_pool: PgPool,
    _files: tempfile::TempDir,
}

fn article_body(serial: u64, name: &str) -> Result<Vec<u8>, String> {
    aifina_core::canonicalize_jcs_bytes(&json!({"id":format!("art_{serial:026}"),"name":name,"articleKind":"PNL_REV","nuDeductibleMode":"DEDUCTIBLE_100","isSensitive":false})).map_err(|e|e.to_string())
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."))
}

struct Pg19PrimaryStandbyDocker {
    network_name: String,
    primary_container: String,
    standby_container: String,
    odyssey_container: String,
    primary_port: u16,
    standby_port: u16,
    odyssey_port: u16,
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

    fn odyssey_rw_dsn(&self, user: &str, pw: &str) -> String {
        format!(
            "postgres://{user}:{pw}@127.0.0.1:{}/{}",
            self.odyssey_port, self.db_name
        )
    }

    fn odyssey_ro_dsn(&self, user: &str, pw: &str) -> String {
        format!(
            "postgres://{user}:{pw}@127.0.0.1:{}/{}_ro",
            self.odyssey_port, self.db_name
        )
    }
}

impl Drop for Pg19PrimaryStandbyDocker {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args([
                "rm",
                "-f",
                &self.odyssey_container,
                &self.standby_container,
                &self.primary_container,
            ])
            .output();
        let _ = Command::new("docker")
            .args(["network", "rm", &self.network_name])
            .output();
    }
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
async fn placement_router_noisy_neighbor_and_standby_lsn_e2e() -> Result<(), String> {
    configuration::check().await?;
    let tenants = Tenants {
        a: Organization::new("01J00000000000000000000011")?,
        b: Organization::new("01J00000000000000000000012")?,
        c: Organization::new("01J00000000000000000000013")?,
    };
    let db = database::prepare(&tenants).await?;
    let server = server::open(&db.pg, &tenants).await?;
    let grant = seat_header::acquire(server.addr, "tok_org_c").await?;
    let (peer, lsn) = receipts::replay(&server, &db, &tenants, &grant).await?;
    replica_fallback::verify(&db, server.addr, peer, &lsn, &grant).await?;
    command_bus::verify(&db, &server, &tenants, &grant).await?;
    let noisy_grant = seat_header::acquire(server.addr, "tok_org_a").await?;
    admission::verify(&db, &tenants, noisy_grant).await
}

#[path = "support/seat_header.rs"]
mod seat_header;
