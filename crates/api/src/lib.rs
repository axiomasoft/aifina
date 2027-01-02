//! Unified Rust HTTP/WS/MCP host (`Axum 0.8 + axum-range 1.0 + utoipa 6 + rmcp =3.12.1`).
//!
//! Enforces `#![forbid(unsafe_code)]`, 9-barrier Tower pipeline (`IdempotencyReplayProbe` strictly
//! before `KillSwitchAndLicenseGate`), RFC 8785 JCS on all external JSON seams, RFC 9457 Problem
//! Details with `hint`, `{b,m,o,p,q,r}` + `lease_token` CAS + `streaming_artifact`, and two-step
//! ticketed WebSocket `/ws/v1/intents`.

#![forbid(unsafe_code)]

pub mod authz_control_cmds;
pub mod authz_cqrs;
pub mod authz_queries;
pub mod authz_runtime;
mod ax_discovery;
pub mod cas_sync_routes;
pub mod copilots;
pub mod idempotency;
pub mod mcp;
pub mod middleware;
pub mod oidc_jwks;
pub mod openapi;
pub mod partner_runtime;
pub mod pii_vault_runtime;
pub mod production;
pub mod router;
pub mod routes;
pub mod sdk_domain_adapters;
pub mod sdk_ecosystem_adapters;
pub mod sdk_host;
pub mod tenancy;
pub mod wasm_bridge;
pub mod wasm_policy;
pub mod wire;
pub mod workers;
pub mod ws;

pub use idempotency::{
    DEFAULT_LEASE_TTL_SECONDS, IN_PROGRESS_RETRY_AFTER_SECONDS, IdempotencyCoordinator,
    ReplayProbeResult, RequestTupleFingerprint, StoredReceiptOutcome, StreamingArtifactDescriptor,
    compute_request_fingerprint, parse_single_byte_range, validate_idempotency_key,
};
pub use mcp::{
    McpJsonRpcRequest, McpJsonRpcResponse, dispatch_stateless_mcp, mcp_method_not_allowed_response,
    rmcp_server_descriptor,
};
pub use middleware::fenced_write_retry::{
    FENCED_RETRY_POLL_INTERVAL_MS, FENCED_RETRY_TOTAL_DEADLINE_MS, FencedRetryableHint,
    FencedWriteRetryLayer, PreservedFencedClaim, RawCasChunkBytes,
};
pub use middleware::pdp_and_rls_prologue::{
    build_validated_8guc_prologue, enforce_tax_hygiene_art86_barrier,
};
pub use middleware::placement_and_rate_limit::{
    admit_placement_and_rate_limit, admit_placement_with_epoch,
    validate_no_rate_limit_override_headers,
};
pub use middleware::placement_guard::{PlacementGuardCommandBus, with_expected_placement_epoch};
pub use middleware::{
    DEFAULT_REQUEST_DEADLINE_SECS, KillSwitchSnapshot, MAX_HTTP_BODY_BYTES, PipelineRequestContext,
    RlsPrologue8Guc,
};
pub use oidc_jwks::{Ed25519JwksVerifier, JwksKeyRing, sign_ed25519_jws, sign_session_jwt};
pub use openapi::{
    AifinaOpenApi, EntitlementsOpenApi, MoneyDto, build_canonical_openapi_document,
    build_canonical_openapi_jcs,
};
pub use partner_runtime::{
    ActivePartnerContext, DEFAULT_PARTNER_ASSERTION_KEY_ID, current_active_partner_ctx,
    revalidate_background_step_live_cp, with_active_partner_ctx,
};
pub use pii_vault_runtime::{
    PiiVaultRuntime, RegisteredRkn179Signer, ResolvedPiiVaultStore, ServerPiiVaultStore,
    load_or_init_external_signing_key,
};
pub use production::{DelegatedReadGrant, GrantVersionMeta, OidcServerConfig, PgServerConfig};
pub use router::bff_auth::{
    BFF_CSRF_HEADER_NAME, BFF_SESSION_COOKIE_NAME, BffSessionStore, DistributedAuthEpochCache,
    compute_stepup_binding_digest, parse_host_session_cookie, spawn_auth_epoch_listener,
    verify_and_consume_stepup_jws,
};
pub use router::{
    ApiConfig, ApiState, AxiomaRouterBuilder, BearerSession, InMemoryFileCustody,
    NINE_BARRIER_ORDER, PartnerSessionBinding, build_router, build_router_with_openapi,
};
pub use routes::bank_payment_orders::handoff::ApprovedOrderVersion;
pub use sdk_host::SdkCompositionOptions;
pub use tenancy::{
    ClientDirectEgressPolicy, EgressMode, EgressRouteRequest, PartnerClientGrantRecord,
    SessionHygieneTracker, SignableTarget, SodGovernanceMode, TaxHygieneAdvisorySignal,
    TaxHygieneArt86Guard, TreasurerSessionObservation,
};
pub use wasm_policy::{DevWasmPluginPolicy, DevWasmWhitelistRequest, LoadWasmPluginRequest};
pub use wire::{
    JtiReplayStore, ResponseMeta, SiblingJwsClaims, SiblingJwsHeader, SuccessEnvelope,
    VerifiedSiblingIdentity, WIRE_SIGNATURE_MAX_SKEW_SECS, WireSignatureInput,
    check_boundary_free_json, check_boundary_free_query, jcs_json_response, jcs_problem_response,
    parse_json_body_strict, verify_axioma_wire_signature, verify_sibling_token,
};
pub use ws::{
    IntentEvent, WS_CLOSE_GOING_AWAY, WS_CLOSE_POLICY_VIOLATION, WS_CLOSE_STAFF_EPOCH_REVOKED,
    WS_INTENTS_SUBPROTOCOL, WS_TICKET_TTL_SECONDS, WsIntentHub, fill_ticket_entropy_with,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-api";

mod adapters;
