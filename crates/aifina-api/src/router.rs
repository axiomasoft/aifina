//! Axum router, shared application state and the nine-barrier HTTP pipeline.

mod authority;
use aifina_ports::CommandBus;
mod bootstrap;
mod command_dispatch;
mod defaults;
mod endpoints;
mod export;
pub(crate) mod forecast;
pub(crate) mod payments;
pub(crate) use payments::handle_push_payment_draft;
mod readiness;
mod sessions;

pub(crate) use command_dispatch::dispatch_idempotent_command;
pub use defaults::InMemoryFileCustody;
use endpoints::{
    handle_healthz, handle_issue_ws_ticket, handle_mcp_v1, handle_openapi_json, handle_org_current,
    handle_org_switch, handle_post_manual_memo, handle_readyz, handle_red_storno,
    handle_ws_intents,
};

pub(crate) use export::{serve_artifact, serve_pinned_artifact};
use payments::{
    handle_batch_sign_payments, handle_finbridge_wakeup, handle_submit_statutory_report,
};

use crate::authz_runtime::AuthzRuntime;
use crate::idempotency::IdempotencyCoordinator;
use crate::middleware::{
    DEFAULT_REQUEST_DEADLINE_SECS, FencedWriteRetryLayer, KillSwitchSnapshot, MAX_HTTP_BODY_BYTES,
    nine_barrier_pipeline,
};
use crate::pii_vault_runtime::PiiVaultRuntime;
use crate::tenancy::{PartnerClientGrantRecord, SessionHygieneTracker, TaxHygieneAdvisorySignal};
use crate::wire::JtiReplayStore;
use crate::ws::WsIntentHub;
use aifina_core::{ActorId, ActorKind, OrgId, SessionId, TenantId};
use aifina_ports::{EntitlementMode, FileCustodyPort, HumanActorProof, SemanticQuery};
use aifina_store_pg::{
    ExternalAuthorityAnchor, ExternalEffectGatewayPort, PerOrgTokenBucket, PgEntitlementStore,
    PlacementRouter, ResumableCasStore, WorkerPool,
};
use arc_swap::ArcSwap;
use axum::Router;
use axum::middleware::from_fn_with_state;
use axum::routing::{any, get, head, post};
use ed25519_dalek::VerifyingKey;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize};
use std::sync::{Arc, Mutex};

/// Partner session epoch binding checked live against `aifina_cp` in Barrier 4 (`M11`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartnerSessionBinding {
    /// Partner accounting firm ID (`prt_...`).
    pub partner_firm_id: String,
    /// Session-bound `cp_partner_staff.assignment_epoch`.
    pub assignment_epoch: i64,
    /// Session-bound `cp_partner_client_grant.engagement_epoch`.
    pub engagement_epoch: i64,
    /// Optional explicit conveyor lane role bound to this partner session.
    pub lane_role: Option<aifina_partners::conveyor::ConveyorRole>,
}

/// Authenticated OAuth 2.1 Bearer session descriptor stored in [`ApiState`].
#[derive(Debug, Clone)]
pub struct BearerSession {
    /// Control-plane tenant ID.
    pub tenant_id: TenantId,
    /// Active organization ID.
    pub org_id: OrgId,
    /// Authenticated actor ID.
    pub actor_id: ActorId,
    /// Actor classification (`Human`, `Ai`, `Service`).
    pub actor_kind: ActorKind,
    /// Session ID.
    pub session_id: SessionId,
    /// Single active role ID (`|active_persona| == 1`).
    pub active_role_id: String,
    /// Session policy epoch.
    pub policy_epoch: u64,
    /// Session staff epoch.
    pub staff_epoch: u64,
    /// Server-verified direction visibility scope (`""` = least-privilege none, `"*"` = all,
    /// or CSV of `dir_...`).
    pub visible_direction_ids: String,
    /// Whether this verified persona may read/write `is_sensitive = true` rows.
    pub read_sensitive: bool,
}

/// Runtime configuration for `aifina-api` (`enable_migrations` MUST be `false` on worker pools!).
#[derive(Debug, Clone)]
pub struct ApiConfig {
    /// Worker pool migration guard (strictly `false` in production workers, `P1.5 §3.3`).
    pub enable_migrations: bool,
    /// Hard streaming HTTP body cap (`4 MiB`).
    pub max_body_bytes: usize,
    /// Request deadline in milliseconds (default `25_000 ms`).
    pub request_deadline_ms: u64,
    /// Optional custom idempotency lease TTL in seconds (default `30 s`).
    pub lease_ttl_secs: Option<i64>,
    /// Per-org WebSocket `RingBuffer` capacity.
    pub ws_ring_capacity: usize,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            enable_migrations: false,
            max_body_bytes: MAX_HTTP_BODY_BYTES,
            request_deadline_ms: DEFAULT_REQUEST_DEADLINE_SECS * 1000,
            lease_ttl_secs: None,
            ws_ring_capacity: 64,
        }
    }
}

type AuthorityDrDepsTuple = (
    Arc<dyn ExternalAuthorityAnchor>,
    Arc<dyn ExternalEffectGatewayPort>,
    VerifyingKey,
);

/// Shared application state powering `aifina-api`.
pub struct ApiState {
    /// Online subscriptions bound by the composition root. Empty on the default host.
    pub finbridge: Vec<Arc<crate::workers::finbridge::Subscription>>,
    pub(crate) ukep: Option<Arc<aifina_pack_ru_connector::ukep::Runtime>>,
    pub(crate) edo: Option<Arc<crate::routes::edo::Relay>>,
    pub(crate) assistant: Option<Arc<crate::copilots::assistant_provider::AssistantHost>>,
    pub(crate) bank: Option<Arc<crate::routes::bank_runtime::BankRuntime>>,
    /// Runtime configuration (`enable_migrations = false`).
    pub config: ApiConfig,
    /// Readiness flag flipped to `false` on shutdown (`GET /readyz` -> `503`).
    pub ready: AtomicBool,
    /// Active in-flight transaction counter drained during `GracefulShutdown`.
    pub active_tx_count: AtomicU64,
    /// Lock-free Kill-Switch snapshot (`< 5 ms` Barrier 7).
    pub kill_switch: ArcSwap<KillSwitchSnapshot>,
    /// Per-module 4-barrier `RegHub` Kill-Switch coordinator (`ArcSwap`).
    pub reghub_killswitch: ArcSwap<aifina_reghub::FourBarrierKillSwitchCoordinator>,
    /// `RegHub` SEP-1865 opaque capability token store (`sha256`-only).
    pub reghub_capabilities: Arc<crate::routes::reghub::CapabilityTokenStore>,
    /// P2.4 server-side authorization runtime (`PersonaRoleRegistry`, `AdaptiveSodEngine`,
    /// `ZeroTtlSnapshotCache`, `McpToolRegistry`, FLS & AuditRead fault injection).
    pub authz: AuthzRuntime,
    /// P2.5 server-side 152-FZ PII Vault runtime (PG 19 / SQLite STRICT + Typst 0.15.1 PDF/A).
    pub pii_vault: Arc<PiiVaultRuntime>,
    /// `cmd_receipt` idempotency coordinator (`TX1` + `TX2` CAS).
    pub idempotency: IdempotencyCoordinator,
    /// WebSocket `/ws/v1/intents` ticket & `RingBuffer` hub.
    pub ws_hub: Arc<WsIntentHub>,
    pub(crate) sibling: crate::production::sibling::SiblingHost,
    /// Process-local wire signature nonce store.
    pub jti_replay_store: JtiReplayStore,
    /// Trusted Ed25519 keys for `X-Sibling-Token`.
    pub sibling_verifying_keys: HashMap<String, VerifyingKey>,
    /// Trusted Ed25519 keys for `X-Axioma-Wire-Signature`.
    pub wire_verifying_keys: HashMap<String, VerifyingKey>,
    /// Default tenant ID for seam calls.
    pub default_tenant_id: TenantId,
    /// Default org ID for seam calls.
    pub default_org_id: OrgId,
    /// Write-side CQRS [`CommandBus`].
    pub command_bus: Arc<dyn CommandBus>,
    /// Read-side CQRS [`SemanticQuery`].
    pub semantic_query: Arc<dyn SemanticQuery>,
    /// Content-addressed [`FileCustodyPort`] for `streaming_artifact` exports.
    pub custody: Arc<dyn FileCustodyPort>,
    /// Control-plane backed [`PlacementRouter`] (`L1` cache + `55000` reload + `WAIT FOR LSN`).
    pub placement_router: Option<Arc<PlacementRouter>>,
    /// Isolated background batch [`WorkerPool`] (`aifina_worker`, `enable_migrations = false`).
    pub worker_pool: Option<WorkerPool>,
    /// Non-overridable Shared-Pod [`PerOrgTokenBucket`] (`<= 4` concurrent OLTP tx / org).
    pub admission_control: Arc<PerOrgTokenBucket>,
    /// Production PostgreSQL 3-plane licensing & ControLLM credit store (present on production PG nodes).
    pub entitlement_store: Option<Arc<PgEntitlementStore>>,
    /// Optional single-signer `.axlic` issuer service (present on issuer nodes ONLY).
    pub axlic_issuer: Option<Arc<aifina_licensing::AxlicIssuerService>>,
    /// Bounded-staleness (`<= 500ms`) partner staff epoch cache + lossless revocation watch (`P2.7`).
    pub partner_epoch_cache: Arc<aifina_partners::staff_epoch_revoker::PartnerStaffEpochCache>,
    /// Control Plane partner epoch repository (`P2.7`).
    pub partner_epoch_repo: Option<Arc<aifina_store_pg::PgPartnerEpochRepository>>,
    /// Control Plane zero-fan-out partner radar repository (`P2.7`).
    pub partner_radar_repo: Option<Arc<aifina_store_pg::PgPartnerRadarRepository>>,
    /// Control Plane + Pod TX2 partner handover repository (`P2.7`).
    pub partner_handover_repo: Option<Arc<aifina_store_pg::PgPartnerHandoverRepository>>,
    /// Control Plane partner white-label brand repository (`P2.7`).
    pub partner_brand_repo: Option<Arc<aifina_store_pg::PgPartnerBrandRepository>>,
    /// Dedicated PureEdDSA Ed25519 signer for partner context-switch assertions (`P2.7`).
    pub partner_assertion_signer: Option<Arc<aifina_partners::assertion::PartnerAssertionSigner>>,
    /// Trusted verifying key ring for partner context-switch assertions (`P2.7`).
    pub partner_assertion_verifier:
        Arc<tokio::sync::RwLock<aifina_partners::assertion::PartnerAssertionVerifier>>,
    /// Tariffler snapshot provider for direct `.axlic` issuance during Client Handover (`P2.7`).
    pub partner_handover_snapshot_provider:
        Option<Arc<dyn aifina_partners::client_handover::HandoverTarifflerSnapshotProvider>>,
    /// Fault/disconnect switch for cross-replica PG `NOTIFY` partner invalidation delivery (`P2.7 §4.5`).
    pub partner_signal_delivery_paused: Arc<AtomicBool>,
    /// When `true` (production PG nodes), unverified orgs & readiness fail closed (`ReadOnlyDeterministic` / `503`).
    pub production_fail_closed: AtomicBool,
    bearer_sessions: Mutex<HashMap<String, BearerSession>>,
    partner_session_bindings: Mutex<HashMap<String, PartnerSessionBinding>>,
    human_actor_proofs: Mutex<HashMap<String, HumanActorProof>>,
    entitlement_modes: Mutex<HashMap<String, EntitlementMode>>,
    policy_epochs: Mutex<HashMap<String, u64>>,
    staff_epochs: Mutex<HashMap<String, u64>>,
    partner_grants: Mutex<HashMap<(String, String), PartnerClientGrantRecord>>,
    sandbox_sessions: Mutex<HashMap<String, bool>>,
    session_hygiene: SessionHygieneTracker,
    tax_hygiene_advisories: Mutex<Vec<TaxHygieneAdvisorySignal>>,
    clock_override_secs: Arc<AtomicI64>,
    /// Counter proving exactly-once TX2 business commits (for CAS tests).
    pub committed_business_writes: AtomicU64,
    /// Optional artificial handler delay (ms) used to test deadline/CAS/shutdown drain.
    pub simulated_handler_delay_ms: AtomicU64,
    pg_tx_slow_hold: Mutex<Option<(String, u32)>>,
    active_slow_org_pg_tx: AtomicUsize,
    peak_slow_org_pg_tx: AtomicUsize,
    /// Resumable 1 MiB CAS upload & RFC 9110 Range download store (`P2.3`).
    pub cas_store: Arc<ResumableCasStore>,
    authority_enforcement_enabled: Arc<AtomicBool>,
    boot_authority: Arc<Mutex<authority::BootAuthority>>,
    authority_anchor: Mutex<Option<Arc<dyn ExternalAuthorityAnchor>>>,
    #[allow(clippy::type_complexity)]
    authority_dr_deps: Mutex<Option<AuthorityDrDepsTuple>>,
    authority_trusted_keys: Mutex<BTreeMap<String, VerifyingKey>>,
}

/// Builds the complete hardened Axum 0.8 router with the strictly ordered 9-Barrier pipeline.
pub fn build_router(state: Arc<ApiState>) -> Router {
    Router::new()
        .merge(crate::ax_discovery::routes())
        .route("/healthz", get(handle_healthz))
        .route("/readyz", get(handle_readyz))
        .route("/api/v1/openapi.json", get(handle_openapi_json))
        .route("/mcp/v1", any(handle_mcp_v1))
        .route(
            "/api/v1/assistant/report",
            post(crate::mcp::services::direct_report),
        )
        .route("/api/v1/personas/ws-ticket", post(handle_issue_ws_ticket))
        .route("/ws/v1/intents", get(handle_ws_intents))
        .route("/api/v1/org/current", get(handle_org_current))
        .route("/api/v1/org/switch", post(handle_org_switch))
        .route(
            "/api/v1/ledger/manual-operations",
            post(handle_post_manual_memo),
        )
        .route(
            "/api/v1/ledger/entries/{entryId}/red-storno",
            post(handle_red_storno),
        )
        .route(
            "/api/v1/bank/payment-orders/batch-sign",
            post(handle_batch_sign_payments),
        )
        .route(
            "/api/v1/bank/payment-orders/{orderId}/push-draft",
            post(handle_push_payment_draft),
        )
        .route(
            "/api/v1/statutory/reports/submit",
            post(handle_submit_statutory_report),
        )
        .route(
            "/api/v1/reports/export/reconciliation",
            post(crate::routes::reports::reconciliation),
        )
        .route("/api/v1/reports/query", post(crate::routes::reports::query))
        .route(
            "/api/v1/reports/export/pdf",
            post(crate::routes::reports::pdf),
        )
        .route(
            "/api/v1/reports/export/xlsx",
            post(crate::routes::reports::xlsx),
        )
        .route(
            "/api/v1/seams/finbridge/wakeup",
            post(handle_finbridge_wakeup),
        )
        .route(
            crate::routes::procurement::PATH,
            post(crate::routes::procurement::import),
        )
        .route(
            crate::routes::attendance::PATH,
            post(crate::routes::attendance::import),
        )
        .route(
            crate::routes::sibling_deals::PATH,
            get(crate::routes::sibling_deals::list).post(crate::routes::sibling_deals::create),
        )
        .route(
            "/api/v1/cas/uploads",
            post(crate::cas_sync_routes::handle_cas_init_upload),
        )
        .route(
            "/api/v1/cas/uploads/{uploadId}",
            head(crate::cas_sync_routes::handle_cas_head_upload)
                .patch(crate::cas_sync_routes::handle_cas_patch_chunk),
        )
        .route(
            "/api/v1/cas/{blobId}",
            get(crate::cas_sync_routes::handle_cas_get_blob),
        )
        .route(
            "/api/v1/sync/deltas",
            get(crate::cas_sync_routes::handle_sync_pull_deltas),
        )
        .route(
            "/api/v1/sync/push",
            post(crate::cas_sync_routes::handle_sync_push),
        )
        .route(
            "/api/v1/authority/claim-dr-writer",
            post(crate::cas_sync_routes::handle_claim_dr_writer),
        )
        .merge(crate::routes::entitlements::entitlements_router())
        .merge(crate::adapters::fx::router())
        .merge(crate::adapters::month_close::router())
        .merge(crate::adapters::metadata::router())
        .merge(crate::routes::tax_regcontent::router())
        .route(
            "/api/v1/ui/screens/ledger.manual_memo",
            get(crate::routes::analytics::account_screen),
        )
        .route(
            "/api/v1/ui/form-preview",
            post(crate::routes::analytics::form_preview),
        )
        .route(
            "/api/v1/analytics/grid-window",
            post(crate::routes::analytics::grid_window),
        )
        .route(
            "/api/v1/analytics/query",
            post(crate::routes::analytics::query),
        )
        .merge(crate::routes::tax_returns::router())
        .merge(crate::routes::bank_connections::router())
        .merge(crate::routes::bank_payment_orders::router())
        .merge(crate::routes::bank_statements::router())
        .merge(crate::routes::scenario::router())
        .merge(crate::routes::bank_acquiring::router())
        .route(
            "/api/v1/treasury/forecast",
            get(forecast::read).post(forecast::generate),
        )
        .merge(crate::routes::edo::router())
        .merge(crate::routes::ukep::router())
        .merge(crate::routes::statutory_delivery::router())
        .merge(crate::routes::assets::router())
        .merge(crate::routes::ui_schema::router())
        .merge(crate::routes::studio::router())
        .merge(crate::routes::primary_docs::router())
        .merge(crate::routes::catering::router())
        .merge(crate::routes::construction::router())
        .merge(crate::routes::holding::router())
        .merge(crate::routes::treasury::router())
        .merge(crate::routes::partner::partner_router())
        .merge(crate::routes::personas::personas_router())
        .merge(crate::routes::pii_vault::pii_vault_router())
        .merge(crate::routes::reghub::router())
        .layer(from_fn_with_state(
            Arc::clone(&state),
            nine_barrier_pipeline,
        ))
        .layer(FencedWriteRetryLayer::new(Arc::clone(&state)))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_util::sync::CancellationToken;

    #[test]
    fn boot_verification_cache_keys_on_org_pod_and_placement_epoch() {
        let state = ApiState::new(ApiConfig::default(), CancellationToken::new());
        state.mark_org_boot_verified("org_01J00000000000000000000001", "pod_a", 1);

        assert!(state.is_org_boot_verified("org_01J00000000000000000000001", "pod_a", 1));
        assert!(
            !state.is_org_boot_verified("org_01J00000000000000000000001", "pod_b", 1),
            "different pod at same epoch MUST NOT reuse cached verification"
        );
        assert!(
            !state.is_org_boot_verified("org_01J00000000000000000000001", "pod_b", 2),
            "moved placement (pod_b, epoch 2) MUST NOT reuse pod_a verification"
        );
        assert!(
            !state.is_org_boot_verified("org_01J00000000000000000000001", "pod_a", 2),
            "same pod at newer epoch MUST require fresh verification"
        );

        state.mark_org_authority_fenced("org_01J00000000000000000000001", "pitr");
        assert!(
            !state.is_org_boot_verified("org_01J00000000000000000000001", "pod_a", 1),
            "fencing org must clear all cached boot verification tuples for that org"
        );
    }
}
