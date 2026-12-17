//! Live `Axum 0.8` (`127.0.0.1:0`) E2E suite for P2.5:
//! 1. Standalone Axum E2E:
//!    - `POST /api/v1/org/pii/subjects/{subjectId}/revoke` under active `402-FZ` hold -> RFC 9457
//!      `HTTP 423 aifina.archive.legal_hold_locked` (JCS) for full shred, `HTTP 200` partial
//!      `OPT_OPERATIONAL_DEK` destruction for consent withdrawal, `HTTP 403
//!      aifina.auth.ai_execution_forbidden` for `ActorKind::Ai`, and fail-closed rejection for
//!      unregistered RKN-179 signers (`Blocker 7`).
//!    - Live `POST /api/v1/ledger/manual-operations` with RF passport/SNILS in `description` ->
//!      intercepted by `PiiLedgerSanitizerMiddleware` in shared `CommandBus` (`HTTP 422`,
//!      `pii_raw_leak_in_ledger_forbidden`, zero echoed PII, zero committed writes).
//!    - Live `POST /api/v1/org/parties` (`kind = 'person'`) -> persists `Физлицо #<party_id>`,
//!      strictly partitions statutory `CORE_PII` vs operational `OPERATIONAL_PII` so consent
//!      withdrawal under hold permanently wipes `phone`, `email`, and `notes` (`Blocker 3`).
//!    - Live production `run_scheduled_expiry_tick` driven by an Ed25519-signed
//!      `ScheduledRetentionMandate` (0 forged `HumanActorProof`, `actor_kind = 'service'`,
//!      `initiator_user_id = officer_id`, `Major 6`).
//! 2. Live PostgreSQL 19 + `ApiState::new_production_pg` E2E:
//!    - Proves `ApiState::new_production_pg` fails closed without persistent external keyring.
//!    - Proves full restart persistence across two `ApiState::new_production_pg` server instances
//!      (subjects, holds, keys, `authz_read_audit` all survive restart, `Blocker 1`).
//!    - Proves 0 bytes of raw PII survive in PG `public.sys_outbox` or `public.cmd_receipt`
//!      (`Blocker 2`).
//!    - Proves PG boot admission / PITR fails closed without verified surviving external WORM
//!      history and replays post-cutoff destruction acts BEFORE opening traffic (`Blocker 6`).

#![forbid(unsafe_code)]

#[path = "support/jwt_harness.rs"]
mod jwt_harness;
use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use aifina_api::pii_vault_runtime::{
    RegisteredRkn179Signer, Rkn179SignerConfigEntry, ServerPiiVaultStore,
};
use aifina_api::workers::crypto_shredding_scheduler::run_scheduled_expiry_tick;
use aifina_api::{ApiConfig, ApiState, BearerSession, PgServerConfig};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_ci::pg19_odyssey::IsolatedPg19WithOdyssey;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_org::PG19_PII_VAULT_DDL;
use aifina_org::pii_vault::retention::utc_date_from_epoch_secs;
use aifina_org::pii_vault::{
    DestructionSlot, PII_LEAK_VIOLATION_CODE, RetentionBasis, Rkn179EntityDetails,
    ScheduledRetentionMandate, SubjectCategory, VaultStatus,
};
use aifina_ports::HumanActorProof;
use aifina_store_pg::control_plane::PodStatus;
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
    ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL, ORG_LOCAL_EPOCH_COORDINATOR_HELPERS_DDL_SQL,
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL, PodCatalogEntry,
    PodTierKind, TenantAccountRecord, TenantPodRepo, apply_control_plane_migrations,
    apply_data_plane_p26_licensing_migrations,
};
use ed25519_dalek::SigningKey;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use jiff::ToSpan;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool, Row};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use std::path::PathBuf;
#[path = "pii_vault_server_e2e/cluster.rs"]
mod cluster;
#[path = "pii_vault_server_e2e/consent.rs"]
mod consent;
#[path = "pii_vault_server_e2e/host.rs"]
mod host;
#[path = "pii_vault_server_e2e/posting.rs"]
mod posting;
#[path = "pii_vault_server_e2e/restart.rs"]
mod restart;
#[path = "pii_vault_server_e2e/standalone.rs"]
mod standalone;
#[path = "pii_vault_server_e2e/worm_recovery.rs"]
mod worm_recovery;

struct VaultFixture {
    su: PgPool,
    ten_id: TenantId,
    org_id: OrgId,
    acct_actor: ActorId,
    admin_actor: ActorId,
    acct_ses: SessionId,
    admin_ses: SessionId,
    pod_id: &'static str,
    worm_path: PathBuf,
    worm_key_path: PathBuf,
    mandates_path: PathBuf,
    pg_cfg: PgServerConfig,
    now_secs: i64,
    _files: tempfile::TempDir,
    _cluster: IsolatedPg19WithOdyssey,
}

const CLUSTER_INIT_SQL: &str =
    include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");

fn now_utc_secs() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1_760_000_000, |d| d.as_secs()),
    )
    .unwrap_or(1_760_000_000)
}

fn deployment_operator() -> Rkn179EntityDetails {
    Rkn179EntityDetails {
        legal_name: "ООО \"Боевой Оператор ПДн\"".to_owned(),
        inn: "7707083893".to_owned(),
        address: "123112, г. Москва, Пресненская наб., д. 12, оф. 401".to_owned(),
    }
}

async fn http_call(
    addr: SocketAddr,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, String, Value), String> {
    let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let bytes = match body {
        Some(v) => canonicalize_jcs_string(&v)
            .map_err(|e| e.to_string())?
            .into_bytes(),
        None => Vec::new(),
    };
    let mut b = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    if !bytes.is_empty() {
        b = b.header("Content-Type", "application/json");
    }
    let req = b
        .body(Full::new(Bytes::from(bytes)))
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let collected = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let raw = String::from_utf8_lossy(&collected).to_string();
    let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    Ok((status, raw, parsed))
}

async fn connect_raw(dsn: &str) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    PgPoolOptions::new()
        .max_connections(6)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn live_pg19_restart_persistence_outbox_zero_pii_and_pitr_worm_boot_gate()
-> Result<(), String> {
    let fixture = cluster::start().await?;
    let (created, expired) = posting::create_and_stop(&fixture).await?;
    restart::verify_persisted(&fixture, &created, &expired).await?;
    worm_recovery::verify(&fixture).await
}

#[path = "support/seat_header.rs"]
mod seat_header;
