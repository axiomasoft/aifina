//! End-to-end HTTP/WS/MCP integration tests over a real Axum 0.8 TCP server (`127.0.0.1:0`)
//! covering ALL P1.5 §3 & §4 invariants:
//! - Strict 9-barrier ordering: `IdempotencyReplayProbe` strictly BEFORE `KillSwitchAndLicenseGate`
//! - `{b,m,o,p,q,r}` fingerprint conflict (`422`), active lease `409 + Retry-After: 2`, expired lease
//!   takeover + `lease_token` CAS (`committed_business_writes == 1`), `streaming_artifact` + `Range` (`206`)
//! - Chunked `4 MiB + 1` -> `413`, float/lone-surrogate -> `400`, `9007199254740992` -> `422`,
//!   recursive Boundary-Free Payload Law (`orgId` deeply nested -> `400`), query `?org_id=` -> `400`
//! - MCP `/mcp/v1`: `GET`/`DELETE` -> `405 + Allow: POST`, `POST /mcp/v1` `rmcp` JSON-RPC -> `200`
//! - `actor_kind = Ai` + `ai_forbidden` -> `403 aifina.auth.ai_execution_forbidden`
//! - `X-Sibling-Token` (Ed25519 JWS <= 45s + JTI anti-replay + `policy_epoch`)
//! - `X-Axioma-Wire-Signature` (Ed25519 over RFC 8785 JCS)
//! - Canonical OpenAPI 3.1 JCS parity against committed `contracts/openapi/aifina-v1.openapi.json`
//! - Two-step ticketed WS `/ws/v1/intents` (`?token`/`?ticket` -> `400`, single-use ticket,
//!   `Sec-WebSocket-Protocol: aifina.intents.v1` strictly with ZERO `ticket.*` echo,
//!   cross-org subscribe -> `1008`, `RingBuffer` `resume`/`resync_required`, `staff_epoch` -> `4001`).

#[path = "api_pipeline_and_ws_test/http_server.rs"]
mod http_server;
#[path = "support/jwt_harness.rs"]
mod jwt_harness;
use http_server::http_request;
use http_server::sign_sibling_jws;
use http_server::spawn_test_server;
#[path = "api_pipeline_and_ws_test/dispatch_cancellation.rs"]
mod dispatch_cancellation;
#[path = "api_pipeline_and_ws_test/proof_and_sessions.rs"]
mod proof_and_sessions;
#[path = "api_pipeline_and_ws_test/receipt_and_range.rs"]
mod receipt_and_range;
#[path = "api_pipeline_and_ws_test/request_validation.rs"]
mod request_validation;
#[path = "api_pipeline_and_ws_test/staff_revocation.rs"]
mod staff_revocation;
#[path = "api_pipeline_and_ws_test/websocket_replay.rs"]
mod websocket_replay;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use aifina_api::{
    ApiConfig, ApiState, BearerSession, KillSwitchSnapshot, SiblingJwsClaims, SiblingJwsHeader,
    WS_CLOSE_POLICY_VIOLATION, WS_CLOSE_STAFF_EPOCH_REVOKED, WS_INTENTS_SUBPROTOCOL,
    fill_ticket_entropy_with, jcs_json_response,
};
use aifina_authz::{SodGovernanceMode, TrustedMfaEvidence, UserRoleAssignment};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_bytes,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, EntitlementMode, HumanActorProof,
    QueryPage, QueryRequest, SemanticQuery,
};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use ed25519_dalek::{Signer, SigningKey};
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::Frame;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_util::sync::CancellationToken;
