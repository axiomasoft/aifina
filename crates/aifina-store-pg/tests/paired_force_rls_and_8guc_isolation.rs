//! Live PG 19 + Axum 0.8 HTTP 64-concurrency isolation, WORM (`42501` runtime/worker vs `55000`
//! owner trigger), `InitPlan` EXPLAIN, `TenantTx` admission, and Dual-DB `T12 fin_entry_seal`
//! parity suite (`P2.2 §4.1, §4.3`, Material #23 §4).

#![forbid(unsafe_code)]

#[path = "../../aifina-api/tests/support/jwt_harness.rs"]
mod jwt_harness;
#[path = "support/seated_http.rs"]
mod seated_http;
pub mod support;

use std::net::SocketAddr;
use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession};
use aifina_core::{ActorId, ActorKind, OrgId, PrefixedUlid, SessionId, TenantId};
use aifina_ports::{CommandBus, SemanticQuery};
use aifina_schema_gen::{baseline_table_specs, compile_all_sqlite_migration};
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, DataPlanePoolFactory, MAX_OLTP_STATEMENT_TIMEOUT_MS,
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL, PerOrgTokenBucket,
    PgCommandBus, PgSemanticQuery, PgStoreError, PlacementRouter, PoolFactoryConfig, PoolProfile,
    TenantPrologueCtx, TenantTx, TenantTxPrologue, apply_control_plane_migrations,
    claim_cmd_receipt_pg19, complete_cmd_receipt_cas_pg19, probe_cmd_receipt_pg19,
    record_cmd_receipt_wal_lsn_pg19, t07_safe_chunk_rows,
};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgPool, Row};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

#[path = "support/pg_databases.rs"]
mod pg_databases;
use pg_databases::TestDatabases;

async fn isolation_database(db: &'static str) -> Result<TestDatabases, String> {
    TestDatabases::create("tenant-isolation", db, None, async |pool| {
        sqlx::raw_sql(PG19_8GUC_AND_PAIRED_RLS_DDL_SQL)
            .execute(pool)
            .await
            .map_err(|e| format!("paired RLS migration: {e}"))?;
        // Cluster roles are shared by all clones. Create them once on the template.
        apply_control_plane_migrations(pool)
            .await
            .map_err(|e| format!("cp migrations: {e}"))
    })
    .await
}

async fn bootstrap_db(pg: &TestDatabases) -> Result<PgPool, String> {
    let su = pg.superuser(pg.src_db).await?;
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

#[path = "paired_force_rls_and_8guc_isolation/concurrent_requests.rs"]
mod concurrent_requests;

#[path = "paired_force_rls_and_8guc_isolation/http_isolation.rs"]
mod http_isolation;

#[path = "paired_force_rls_and_8guc_isolation/http_sessions.rs"]
mod http_sessions;

#[path = "paired_force_rls_and_8guc_isolation/postgres_seals.rs"]
mod postgres_seals;

#[path = "paired_force_rls_and_8guc_isolation/receipt_migration.rs"]
mod receipt_migration;

#[path = "paired_force_rls_and_8guc_isolation/sqlite_seals.rs"]
mod sqlite_seals;

#[path = "paired_force_rls_and_8guc_isolation/vat_advance.rs"]
mod vat_advance;

#[path = "paired_force_rls_and_8guc_isolation/regimes_scope.rs"]
mod regimes_scope;
