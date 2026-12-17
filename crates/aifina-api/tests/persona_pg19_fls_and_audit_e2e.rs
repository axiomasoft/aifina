//! Live PostgreSQL 19 + Axum 0.8 E2E suite for P2.4:
//! - 8-GUC transaction context propagation (`app.active_persona`, `app.read_sensitive`) after
//!   `POST /api/v1/personas/activate` + pooled connection reuse isolation across turns.
//! - Live PG19 `fin_journal_entry` / `fin_journal_line` dual-leg `is_sensitive` FLS,
//!   `OverlaySandbox` parity, `ERR_SENSITIVE_SCOPE_DENIED` on sensitive drill-down.
//! - Fail-closed `AuditRead` (`Δ1`): injected `authz_read_audit` insert failure AND commit failure
//!   through live `GET /api/v1/reports/fls-ledger` and `GET /api/v1/reports/export/stream` returning
//!   RFC 9457 `ProblemDetails` with ZERO protected bytes and ZERO committed audit rows.

#![forbid(unsafe_code)]
#[path = "support/actor_seats.rs"]
mod actor_seats;
#[path = "support/journal_command.rs"]
mod journal_host;
#[path = "support/licensed_bus.rs"]
mod licensed_bus;

#[path = "persona_pg19_fls_and_audit_e2e/http.rs"]
mod http;
#[path = "support/jwt_harness.rs"]
mod jwt_harness;
#[path = "support/pg_database.rs"]
mod pg_database;
use http::http_call;
#[path = "persona_pg19_fls_and_audit_e2e/grant_expiry.rs"]
mod grant_expiry;
#[path = "persona_pg19_fls_and_audit_e2e/journal_audit.rs"]
mod journal_audit;

use std::net::SocketAddr;
use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_ports::{CommandBus, CommandEnvelope, HumanActorProof, SemanticQuery};
use aifina_store_pg::{
    DataPlanePoolFactory, PerOrgTokenBucket, PgCommandBus, PgSemanticQuery, PgStoreError,
    PlacementFreezeState, PlacementRouter, PodRoute, PodTierKind, PoolFactoryConfig, PoolProfile,
    TenantPrologueCtx, TenantTx, TenantTxPrologue, bump_authz_rules_version_in_tx,
    read_current_8guc_context,
};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use pg_database::TestDatabase;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgPool, Row};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
