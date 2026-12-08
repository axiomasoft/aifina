//! Axum 0.8 router, `ApiState`, default in-memory `FileCustodyPort` / `CommandBus` / `SemanticQuery`
//! backends, and canonical HTTP/WS/MCP route handlers.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_org::pii_vault::PiiLedgerSanitizerMiddleware;
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, CustodyBlobRef, CustodyHoldMode,
    CustodyHoldReceipt, CustodyIntegrityVerdict, CustodyPutReceipt, EntitlementMode,
    FileCustodyPort, HumanActorProof, OutboxEvent, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_store_pg::{
    AuthorityDrContext, ExternalAuthorityAnchor, ExternalEffectGatewayPort, HttpTx2Bridge,
    PerOrgTokenBucket, PgEntitlementStore, PgFileCustody, PgStoreError, PgTx2Hook, PlacementRouter,
    ResumableCasStore, RuntimeAuthorityGuard, RuntimeAuthorityTokenV1, WorkerPool,
    with_http_tx2_bridge, with_pg_custody_context,
};
use arc_swap::ArcSwap;
use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path as AxumPath, State, WebSocketUpgrade};
use axum::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode, Uri};
use axum::middleware::from_fn_with_state;
use axum::routing::{any, get, head, post};
use ed25519_dalek::VerifyingKey;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::authz_cqrs::{AuthzCommandBus, with_human_proof_ctx};
use crate::authz_queries::AuthzSemanticQuery;
use crate::authz_runtime::AuthzRuntime;
use crate::idempotency::{
    IdempotencyCoordinator, StoredReceiptOutcome, StreamingArtifactDescriptor,
    parse_single_byte_range,
};
use crate::mcp::{McpJsonRpcRequest, dispatch_stateless_mcp};
use crate::middleware::{
    DEFAULT_REQUEST_DEADLINE_SECS, FencedRetryableHint, FencedWriteRetryLayer, KillSwitchSnapshot,
    MAX_HTTP_BODY_BYTES, PipelineRequestContext, current_epoch_secs, nine_barrier_pipeline,
};
use crate::openapi::{
    HealthResponseDto, ReadinessResponseDto, WsTicketResponseDto, build_canonical_openapi_document,
};
use crate::pii_vault_runtime::{PiiVaultRuntime, ResolvedPiiVaultStore};
use crate::tenancy::{
    PartnerClientGrantRecord, SessionHygieneTracker, SignableTarget, SodGovernanceMode,
    TaxHygieneAdvisorySignal, TaxHygieneArt86Guard, TreasurerSessionObservation,
};
use crate::wire::{
    JtiReplayStore, ResponseMeta, SuccessEnvelope, jcs_json_response, jcs_problem_response,
    jcs_problem_response_with_headers,
};
use crate::ws::{WS_INTENTS_SUBPROTOCOL, WsIntentHub, handle_ws_intents_upgrade};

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
    /// Runtime configuration (`enable_migrations = false`).
    pub config: ApiConfig,
    /// Readiness flag flipped to `false` on shutdown (`GET /readyz` -> `503`).
    pub ready: AtomicBool,
    /// Active in-flight transaction counter drained during `GracefulShutdown`.
    pub active_tx_count: AtomicU64,
    /// Lock-free Kill-Switch snapshot (`< 5 ms` Barrier 7).
    pub kill_switch: ArcSwap<KillSwitchSnapshot>,
    /// P2.4 server-side authorization runtime (`PersonaRoleRegistry`, `AdaptiveSodEngine`,
    /// `ZeroTtlSnapshotCache`, `McpToolRegistry`, FLS & AuditRead fault injection).
    pub authz: AuthzRuntime,
    /// P2.5 server-side 152-FZ PII Vault runtime (PG 19 / SQLite STRICT + Typst 0.15.1 PDF/A).
    pub pii_vault: Arc<PiiVaultRuntime>,
    /// `cmd_receipt` idempotency coordinator (`TX1` + `TX2` CAS).
    pub idempotency: IdempotencyCoordinator,
    /// WebSocket `/ws/v1/intents` ticket & `RingBuffer` hub.
    pub ws_hub: Arc<WsIntentHub>,
    /// Anti-replay 60s JTI store for `X-Flex-Sibling-Token`.
    pub jti_replay_store: JtiReplayStore,
    /// Trusted Ed25519 keys for `X-Flex-Sibling-Token`.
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
    boot_verified_orgs: Arc<Mutex<HashSet<(String, String, i64)>>>,
    authority_fenced_orgs: Mutex<HashMap<String, String>>,
    authority_anchor: Mutex<Option<Arc<dyn ExternalAuthorityAnchor>>>,
    #[allow(clippy::type_complexity)]
    authority_dr_deps: Mutex<Option<AuthorityDrDepsTuple>>,
    authority_trusted_keys: Mutex<BTreeMap<String, VerifyingKey>>,
}

fn make_clock_fn(clock_override: Arc<AtomicI64>) -> Arc<dyn Fn() -> i64 + Send + Sync> {
    Arc::new(move || {
        let v = clock_override.load(Ordering::Acquire);
        if v >= 0 {
            return v;
        }
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0i64, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
    })
}

impl ApiState {
    /// Constructs an [`ApiState`] wired with default in-memory `CommandBus`, `SemanticQuery`,
    /// and WORM `FileCustodyPort` implementations.
    #[must_use]
    pub fn new(config: ApiConfig, shutdown_token: CancellationToken) -> Self {
        let ws_hub = Arc::new(WsIntentHub::new(config.ws_ring_capacity, shutdown_token));
        let authz = AuthzRuntime::default();
        let clock_override = Arc::new(AtomicI64::new(-1));
        let clock_fn = make_clock_fn(Arc::clone(&clock_override));
        let raw_bus: Arc<dyn CommandBus> = Arc::new(DefaultInMemoryCommandBus);
        let raw_query: Arc<dyn SemanticQuery> = Arc::new(DefaultInMemorySemanticQuery);
        let authz_bus: Arc<dyn CommandBus> = Arc::new(AuthzCommandBus::new(
            raw_bus,
            authz.clone(),
            None,
            Arc::clone(&clock_fn),
        ));
        let command_bus: Arc<dyn CommandBus> =
            Arc::new(PiiLedgerSanitizerMiddleware::new(authz_bus));
        let semantic_query: Arc<dyn SemanticQuery> = Arc::new(AuthzSemanticQuery::new(
            raw_query,
            authz.clone(),
            None,
            clock_fn,
        ));
        Self {
            config,
            ready: AtomicBool::new(true),
            active_tx_count: AtomicU64::new(0),
            kill_switch: ArcSwap::from_pointee(KillSwitchSnapshot::default()),
            authz,
            pii_vault: Arc::new(PiiVaultRuntime::new_standalone_sqlite()),
            idempotency: IdempotencyCoordinator::new(),
            ws_hub,
            jti_replay_store: JtiReplayStore::default(),
            sibling_verifying_keys: HashMap::new(),
            wire_verifying_keys: HashMap::new(),
            default_tenant_id: TenantId::from_parts(1_700_000_000_000, 0, 1),
            default_org_id: OrgId::from_parts(1_700_000_000_000, 0, 1),
            command_bus,
            semantic_query,
            custody: Arc::new(InMemoryFileCustody::default()),
            placement_router: None,
            worker_pool: None,
            admission_control: Arc::new(PerOrgTokenBucket::new()),
            entitlement_store: None,
            axlic_issuer: None,
            partner_epoch_cache: Arc::new(
                aifina_partners::staff_epoch_revoker::PartnerStaffEpochCache::new(
                    aifina_partners::staff_epoch_revoker::MAX_CACHE_STALENESS_MS,
                ),
            ),
            partner_epoch_repo: None,
            partner_radar_repo: None,
            partner_handover_repo: None,
            partner_brand_repo: None,
            partner_assertion_signer: None,
            partner_assertion_verifier: Arc::new(tokio::sync::RwLock::new(
                aifina_partners::assertion::PartnerAssertionVerifier::new(),
            )),
            partner_handover_snapshot_provider: None,
            partner_signal_delivery_paused: Arc::new(AtomicBool::new(false)),
            production_fail_closed: AtomicBool::new(false),
            bearer_sessions: Mutex::new(HashMap::new()),
            partner_session_bindings: Mutex::new(HashMap::new()),
            human_actor_proofs: Mutex::new(HashMap::new()),
            entitlement_modes: Mutex::new(HashMap::new()),
            policy_epochs: Mutex::new(HashMap::new()),
            staff_epochs: Mutex::new(HashMap::new()),
            partner_grants: Mutex::new(HashMap::new()),
            sandbox_sessions: Mutex::new(HashMap::new()),
            session_hygiene: SessionHygieneTracker::default(),
            tax_hygiene_advisories: Mutex::new(Vec::new()),
            clock_override_secs: clock_override,
            committed_business_writes: AtomicU64::new(0),
            simulated_handler_delay_ms: AtomicU64::new(0),
            pg_tx_slow_hold: Mutex::new(None),
            active_slow_org_pg_tx: AtomicUsize::new(0),
            peak_slow_org_pg_tx: AtomicUsize::new(0),
            cas_store: Arc::new(
                ResumableCasStore::new(
                    std::env::temp_dir().join(format!("aifina-cas-{}", std::process::id())),
                )
                .unwrap_or_else(|_| {
                    ResumableCasStore::new("/tmp/aifina-cas-fallback")
                        .unwrap_or_else(|_e| std::process::abort())
                }),
            ),
            authority_enforcement_enabled: Arc::new(AtomicBool::new(false)),
            boot_verified_orgs: Arc::new(Mutex::new(HashSet::new())),
            authority_fenced_orgs: Mutex::new(HashMap::new()),
            authority_anchor: Mutex::new(None),
            authority_dr_deps: Mutex::new(None),
            authority_trusted_keys: Mutex::new(BTreeMap::new()),
        }
    }

    /// Enables or disables mandatory fail-closed authority boot admission on mutating requests.
    pub fn enable_authority_enforcement(&self, enabled: bool) {
        self.authority_enforcement_enabled
            .store(enabled, Ordering::Release);
    }

    /// Returns whether mandatory authority boot admission enforcement is active.
    #[must_use]
    pub fn is_authority_enforcement_enabled(&self) -> bool {
        self.authority_enforcement_enabled.load(Ordering::Acquire)
    }

    /// Marks `(org_id, pod_id, placement_epoch)` as having passed external-anchor boot authority
    /// admission (or signed DR promotion). Scoped strictly to pod and placement epoch so any move
    /// to another pod or epoch requires fresh external-anchor verification.
    pub fn mark_org_boot_verified(&self, org_id: &str, pod_id: &str, placement_epoch: i64) {
        if let Ok(mut g) = self.boot_verified_orgs.lock() {
            g.insert((org_id.to_owned(), pod_id.to_owned(), placement_epoch));
        }
    }

    /// Returns whether `(org_id, pod_id, placement_epoch)` has passed boot authority admission.
    #[must_use]
    pub fn is_org_boot_verified(&self, org_id: &str, pod_id: &str, placement_epoch: i64) -> bool {
        self.boot_verified_orgs
            .lock()
            .ok()
            .is_some_and(|g| g.contains(&(org_id.to_owned(), pod_id.to_owned(), placement_epoch)))
    }

    /// Configures an external authority anchor for boot admission verification.
    pub fn configure_authority_anchor(
        &self,
        anchor: Arc<dyn ExternalAuthorityAnchor>,
        trusted_keys: BTreeMap<String, VerifyingKey>,
    ) {
        if let Ok(mut g) = self.authority_anchor.lock() {
            *g = Some(anchor);
        }
        if let Ok(mut k) = self.authority_trusted_keys.lock() {
            *k = trusted_keys;
        }
        self.enable_authority_enforcement(true);
    }

    /// Overrides `cas_store` root directory for isolated test/server runs.
    pub fn set_cas_store(&mut self, store: Arc<ResumableCasStore>) {
        self.cas_store = store;
    }

    /// Configures external authority anchor, effect gateway, owner recovery pubkey, and privileged
    /// DR authority pool for boot admission & `CommandBus`-routed DR failover.
    pub fn configure_authority_guard(
        &self,
        anchor: Arc<dyn ExternalAuthorityAnchor>,
        gateway: Arc<dyn ExternalEffectGatewayPort>,
        owner_recovery_pubkey: VerifyingKey,
        trusted_keys: BTreeMap<String, VerifyingKey>,
    ) {
        if let Ok(mut g) = self.authority_anchor.lock() {
            *g = Some(Arc::clone(&anchor));
        }
        if let Ok(mut g) = self.authority_dr_deps.lock() {
            *g = Some((
                Arc::clone(&anchor),
                Arc::clone(&gateway),
                owner_recovery_pubkey,
            ));
        }
        if let Ok(mut k) = self.authority_trusted_keys.lock() {
            *k = trusted_keys;
        }
        if let Some(router) = &self.placement_router {
            router.configure_authority_dr(AuthorityDrContext {
                anchor,
                gateway,
                owner_recovery_pubkey,
                authority_pool: None,
            });
        }
        self.enable_authority_enforcement(true);
    }

    #[allow(dead_code)]
    pub(crate) fn authority_dr_deps(&self) -> Option<AuthorityDrDepsTuple> {
        self.authority_dr_deps.lock().ok().and_then(|g| g.clone())
    }

    fn authority_anchor(&self) -> Option<Arc<dyn ExternalAuthorityAnchor>> {
        self.authority_anchor.lock().ok().and_then(|g| g.clone())
    }

    /// Marks `org_id` as authority-fenced so ordinary HTTP mutations return `423 aifina.sys.fenced_reconciliation`.
    pub fn mark_org_authority_fenced(&self, org_id: &str, reason: &str) {
        if let Ok(mut g) = self.boot_verified_orgs.lock() {
            g.retain(|(o, _, _)| o != org_id);
        }
        if let Ok(mut g) = self.authority_fenced_orgs.lock() {
            g.insert(org_id.to_owned(), reason.to_owned());
        }
    }

    /// Clears authority fence on `org_id` after `ClaimDisasterRecoveryWriterCommand` succeeds.
    pub fn clear_org_authority_fence(&self, org_id: &str) {
        if let Ok(mut g) = self.authority_fenced_orgs.lock() {
            g.remove(org_id);
        }
    }

    /// Returns whether `org_id` is fenced for authority reconciliation (`423`).
    pub async fn is_org_authority_fenced(&self, org_id: &str) -> bool {
        self.authority_fenced_orgs
            .lock()
            .ok()
            .is_some_and(|g| g.contains_key(org_id))
    }

    /// Verifies runtime worker boot admission strictly before starting egress workers or serving.
    /// FAILS CLOSED if no external authority anchor or placement router is configured!
    /// Quarantines and fences `ctx.org_id` (`423 aifina.sys.fenced_reconciliation`) on PITR/clone mismatch.
    pub async fn verify_authority_boot_admission(
        &self,
        ctx: &TenantCtx,
        placement_epoch: i64,
        token_opt: Option<&RuntimeAuthorityTokenV1>,
        now_utc_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let Some(anchor) = self.authority_anchor() else {
            let reason = "external authority anchor not configured; fail-closed boot fence";
            self.mark_org_authority_fenced(ctx.org_id.as_str(), reason);
            return Err(ProblemDetails::from_code(
                "aifina.sys.fenced_reconciliation",
                reason,
            ));
        };
        let Some(router) = &self.placement_router else {
            let reason = "placement router not configured for boot authority verification";
            self.mark_org_authority_fenced(ctx.org_id.as_str(), reason);
            return Err(ProblemDetails::from_code(
                "aifina.sys.fenced_reconciliation",
                reason,
            ));
        };
        let route = router.resolve(ctx.org_id.as_str()).await.map_err(|e| {
            self.mark_org_authority_fenced(ctx.org_id.as_str(), &e.to_string());
            e.to_problem_details()
        })?;
        let Some(pool) = router.rw_pool_for_pod(&route.pod_id) else {
            let reason = "pod rw pool unavailable during boot admission check";
            self.mark_org_authority_fenced(ctx.org_id.as_str(), reason);
            return Err(ProblemDetails::from_code(
                "aifina.sys.fenced_reconciliation",
                reason,
            ));
        };
        let keys = self
            .authority_trusted_keys
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        let effective_epoch = route.placement_epoch.max(placement_epoch);
        match RuntimeAuthorityGuard::verify_boot_admission(
            &pool,
            ctx,
            effective_epoch,
            anchor.as_ref(),
            token_opt,
            &keys,
            now_utc_ms,
        )
        .await
        {
            Ok(_) => {
                // Blocker 6 root invariant: Before opening PG traffic / after PITR, verify
                // surviving external WORM destruction history against the DB's last committed
                // destruction timestamp (NOT future wall-clock boot time, so ordinary restarts
                // pass with intact pre-restart WORM history!) and replay ALL surviving acts for
                // every org whose database hosts `public.pii_vault_subject` (fail-closed!).
                if let Ok(ResolvedPiiVaultStore::Pg(pg_store)) = self.pii_vault.store_for_ctx(ctx)
                    && pg_store
                        .has_pii_vault_schema(ctx.org_id.as_str())
                        .await
                        .map_err(|e| e.to_problem_details())?
                    && let Err(err) = self
                        .pii_vault
                        .verify_and_replay_worm_history_for_org(ctx, 0)
                        .await
                {
                    let reason =
                        format!("pre-traffic PII WORM destruction replay failed closed: {err}");
                    self.mark_org_authority_fenced(ctx.org_id.as_str(), &reason);
                    return Err(ProblemDetails::from_code(
                        "aifina.sys.fenced_reconciliation",
                        reason,
                    ));
                }
                self.clear_org_authority_fence(ctx.org_id.as_str());
                self.mark_org_boot_verified(
                    ctx.org_id.as_str(),
                    &route.pod_id,
                    route.placement_epoch,
                );
                Ok(())
            }
            Err(err) => {
                self.mark_org_authority_fenced(ctx.org_id.as_str(), &err.to_string());
                Err(err.to_problem_details())
            }
        }
    }

    /// Unconditionally verifies boot authority admission for every organization hosted on `pod_id`
    /// (or all Control Plane organizations when `pod_id` is `None`). Fails closed on missing anchor,
    /// unreachable CP, or any organization failing external authority verification.
    pub async fn verify_all_hosted_orgs_on_boot(
        &self,
        pod_id: Option<&str>,
        now_utc_ms: i64,
    ) -> Result<usize, ProblemDetails> {
        if self.authority_anchor().is_none() {
            return Err(ProblemDetails::from_code(
                "aifina.sys.fenced_reconciliation",
                "external authority anchor missing at server boot",
            ));
        }
        let Some(router) = &self.placement_router else {
            return Err(ProblemDetails::from_code(
                "aifina.sys.fenced_reconciliation",
                "placement router missing at server boot",
            ));
        };
        let orgs = router
            .list_placed_orgs(pod_id)
            .await
            .map_err(|e| e.to_problem_details())?;
        for (ten_raw, org_raw, epoch) in &orgs {
            let tenant_id = TenantId::parse(ten_raw).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.sys.fenced_reconciliation",
                    format!("invalid CP tenant_id `{ten_raw}` at boot: {e}"),
                )
            })?;
            let org_id = OrgId::parse(org_raw).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.sys.fenced_reconciliation",
                    format!("invalid CP org_id `{org_raw}` at boot: {e}"),
                )
            })?;
            let boot_ctx = TenantCtx {
                tenant_id,
                org_id,
                actor_id: ActorId::from_parts(1_700_000_000_000, 0, 1),
                actor_kind: ActorKind::Service,
                session_id: SessionId::from_parts(1_700_000_000_000, 0, 1),
                active_role_id: "sys.worker".to_owned(),
                policy_epoch: 1,
                staff_epoch: 1,
                correlation_id: CommandReceiptId::generate(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: false,
            };
            self.verify_authority_boot_admission(&boot_ctx, *epoch, None, now_utc_ms)
                .await?;
        }
        Ok(orgs.len())
    }

    /// Directly constructs a PostgreSQL-backed [`ApiState`] without EVER calling `Self::new` or
    /// instantiating in-memory `CommandBus`, `SemanticQuery`, `FileCustodyPort`, or SQLite PII Vault.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub(crate) fn assemble_pg_state(
        config: ApiConfig,
        placement_router: Arc<PlacementRouter>,
        admission_control: Arc<PerOrgTokenBucket>,
        command_bus: Arc<dyn CommandBus>,
        semantic_query: Arc<dyn SemanticQuery>,
        pii_vault: Arc<PiiVaultRuntime>,
        worker_pool: Option<WorkerPool>,
        entitlement_store: Option<Arc<PgEntitlementStore>>,
        axlic_issuer: Option<Arc<aifina_licensing::AxlicIssuerService>>,
        production_fail_closed: bool,
        shutdown_token: CancellationToken,
    ) -> Self {
        let ws_hub = Arc::new(WsIntentHub::new(config.ws_ring_capacity, shutdown_token));
        let authz = AuthzRuntime::default();
        let clock_override = Arc::new(AtomicI64::new(-1));
        let clock_fn = make_clock_fn(Arc::clone(&clock_override));
        let authority_enforcement_enabled = Arc::new(AtomicBool::new(false));
        let boot_verified_orgs: Arc<Mutex<HashSet<(String, String, i64)>>> =
            Arc::new(Mutex::new(HashSet::new()));
        let enforced_flag = Arc::clone(&authority_enforcement_enabled);
        let verified_set = Arc::clone(&boot_verified_orgs);
        placement_router.set_boot_verified_predicate(Arc::new(move |org, pod, epoch| {
            if !enforced_flag.load(Ordering::Acquire) {
                return true;
            }
            verified_set
                .lock()
                .ok()
                .is_some_and(|g| g.contains(&(org.to_owned(), pod.to_owned(), epoch)))
        }));
        let custody: Arc<dyn FileCustodyPort> = Arc::new(PgFileCustody::new(
            Arc::clone(&placement_router),
            Arc::clone(&admission_control),
        ));
        let router_opt = Some(Arc::clone(&placement_router));
        let authz_bus: Arc<dyn CommandBus> = Arc::new(AuthzCommandBus::new(
            command_bus,
            authz.clone(),
            router_opt.clone(),
            Arc::clone(&clock_fn),
        ));
        let wrapped_bus: Arc<dyn CommandBus> =
            Arc::new(PiiLedgerSanitizerMiddleware::new(authz_bus));
        let wrapped_query: Arc<dyn SemanticQuery> = Arc::new(AuthzSemanticQuery::new(
            semantic_query,
            authz.clone(),
            router_opt,
            clock_fn,
        ));
        let (partner_epoch_repo, partner_radar_repo, partner_handover_repo, partner_brand_repo) =
            if let Some(cp_pool) = placement_router.cp_pool() {
                (
                    Some(Arc::new(aifina_store_pg::PgPartnerEpochRepository::new(
                        cp_pool.clone(),
                    ))),
                    Some(Arc::new(aifina_store_pg::PgPartnerRadarRepository::new(
                        cp_pool.clone(),
                    ))),
                    Some(Arc::new(aifina_store_pg::PgPartnerHandoverRepository::new(
                        cp_pool.clone(),
                        Arc::clone(&placement_router),
                    ))),
                    Some(Arc::new(aifina_store_pg::PgPartnerBrandRepository::new(
                        cp_pool.clone(),
                    ))),
                )
            } else {
                (None, None, None, None)
            };
        let partner_epoch_cache = Arc::new(
            aifina_partners::staff_epoch_revoker::PartnerStaffEpochCache::new(
                aifina_partners::staff_epoch_revoker::MAX_CACHE_STALENESS_MS,
            ),
        );
        Self {
            config,
            ready: AtomicBool::new(true),
            active_tx_count: AtomicU64::new(0),
            kill_switch: ArcSwap::from_pointee(KillSwitchSnapshot::default()),
            authz,
            pii_vault,
            idempotency: IdempotencyCoordinator::new(),
            ws_hub,
            jti_replay_store: JtiReplayStore::default(),
            sibling_verifying_keys: HashMap::new(),
            wire_verifying_keys: HashMap::new(),
            default_tenant_id: TenantId::from_parts(1_700_000_000_000, 0, 1),
            default_org_id: OrgId::from_parts(1_700_000_000_000, 0, 1),
            command_bus: wrapped_bus,
            semantic_query: wrapped_query,
            custody,
            placement_router: Some(placement_router),
            worker_pool,
            admission_control,
            entitlement_store,
            axlic_issuer,
            partner_epoch_cache,
            partner_epoch_repo,
            partner_radar_repo,
            partner_handover_repo,
            partner_brand_repo,
            partner_assertion_signer: None,
            partner_assertion_verifier: Arc::new(tokio::sync::RwLock::new(
                aifina_partners::assertion::PartnerAssertionVerifier::new(),
            )),
            partner_handover_snapshot_provider: None,
            partner_signal_delivery_paused: Arc::new(AtomicBool::new(false)),
            production_fail_closed: AtomicBool::new(production_fail_closed),
            bearer_sessions: Mutex::new(HashMap::new()),
            partner_session_bindings: Mutex::new(HashMap::new()),
            human_actor_proofs: Mutex::new(HashMap::new()),
            entitlement_modes: Mutex::new(HashMap::new()),
            policy_epochs: Mutex::new(HashMap::new()),
            staff_epochs: Mutex::new(HashMap::new()),
            partner_grants: Mutex::new(HashMap::new()),
            sandbox_sessions: Mutex::new(HashMap::new()),
            session_hygiene: SessionHygieneTracker::default(),
            tax_hygiene_advisories: Mutex::new(Vec::new()),
            clock_override_secs: clock_override,
            committed_business_writes: AtomicU64::new(0),
            simulated_handler_delay_ms: AtomicU64::new(0),
            pg_tx_slow_hold: Mutex::new(None),
            active_slow_org_pg_tx: AtomicUsize::new(0),
            peak_slow_org_pg_tx: AtomicUsize::new(0),
            cas_store: Arc::new(
                ResumableCasStore::new(
                    std::env::temp_dir().join(format!("aifina-cas-{}", std::process::id())),
                )
                .unwrap_or_else(|_| {
                    ResumableCasStore::new("/tmp/aifina-cas-fallback")
                        .unwrap_or_else(|_e| std::process::abort())
                }),
            ),
            authority_enforcement_enabled,
            boot_verified_orgs,
            authority_fenced_orgs: Mutex::new(HashMap::new()),
            authority_anchor: Mutex::new(None),
            authority_dr_deps: Mutex::new(None),
            authority_trusted_keys: Mutex::new(BTreeMap::new()),
        }
    }

    /// Constructs an [`ApiState`] wired with explicit [`PlacementRouter`],
    /// [`PerOrgTokenBucket`], [`CommandBus`], and [`SemanticQuery`] components
    /// without invoking `Self::new` or constructing any in-memory adapters.
    #[must_use]
    pub fn with_pg_components(
        config: ApiConfig,
        placement_router: Arc<PlacementRouter>,
        admission_control: Arc<PerOrgTokenBucket>,
        command_bus: Arc<dyn CommandBus>,
        semantic_query: Arc<dyn SemanticQuery>,
        shutdown_token: CancellationToken,
    ) -> Self {
        let pii_vault = Arc::new(PiiVaultRuntime::new_pg_routed(Arc::clone(
            &placement_router,
        )));
        Self::assemble_pg_state(
            config,
            placement_router,
            admission_control,
            command_bus,
            semantic_query,
            pii_vault,
            None,
            None,
            None,
            false,
            shutdown_token,
        )
    }

    /// Constructs a standalone [`ApiState`] wrapping custom inner [`CommandBus`] and
    /// [`SemanticQuery`] implementations with the P2.4 [`AuthzCommandBus`] and
    /// [`AuthzSemanticQuery`] decorators.
    #[must_use]
    pub fn with_inner_cqrs(
        config: ApiConfig,
        command_bus: Arc<dyn CommandBus>,
        semantic_query: Arc<dyn SemanticQuery>,
        shutdown_token: CancellationToken,
    ) -> Self {
        let mut state = Self::new(config, shutdown_token);
        let clock_fn = make_clock_fn(Arc::clone(&state.clock_override_secs));
        let authz_bus: Arc<dyn CommandBus> = Arc::new(AuthzCommandBus::new(
            command_bus,
            state.authz.clone(),
            None,
            Arc::clone(&clock_fn),
        ));
        state.command_bus = Arc::new(PiiLedgerSanitizerMiddleware::new(authz_bus));
        state.semantic_query = Arc::new(AuthzSemanticQuery::new(
            semantic_query,
            state.authz.clone(),
            None,
            clock_fn,
        ));
        state
    }

    /// Registers an authenticated OAuth 2.1 Bearer token session.
    pub fn register_bearer_session(&self, token: impl Into<String>, session: BearerSession) {
        if let Ok(mut guard) = self.policy_epochs.lock() {
            guard
                .entry(session.org_id.to_string())
                .or_insert(session.policy_epoch);
        }
        if let Ok(mut guard) = self.staff_epochs.lock() {
            guard
                .entry(session.actor_id.to_string())
                .or_insert(session.staff_epoch);
        }
        let _ = self.authz.with_lock(|st| {
            st.staff_epochs
                .entry(session.actor_id.to_string())
                .or_insert(session.staff_epoch);
            Ok(())
        });
        if let Ok(mut guard) = self.bearer_sessions.lock() {
            guard.insert(token.into(), session);
        }
    }

    /// Looks up a Bearer session by raw token string.
    #[must_use]
    pub fn lookup_bearer_session(&self, token: &str) -> Option<BearerSession> {
        self.bearer_sessions
            .lock()
            .ok()
            .and_then(|g| g.get(token).cloned())
    }

    /// Updates `active_role_id` and `read_sensitive` on matching active bearer sessions after
    /// `POST /api/v1/personas/activate`.
    pub fn update_session_active_persona(
        &self,
        session_id: &SessionId,
        active_persona: &str,
        read_sensitive: bool,
    ) {
        if let Ok(mut guard) = self.bearer_sessions.lock() {
            for sess in guard.values_mut() {
                if &sess.session_id == session_id {
                    sess.active_role_id = active_persona.to_owned();
                    sess.read_sensitive = read_sensitive;
                }
            }
        }
    }

    /// Binds a Bearer token to an L0 partner firm/assignment/engagement epoch triple checked live
    /// against Control Plane `aifina_cp` in Barrier 4 (and synced to `AuthzRuntime` for direct `CommandBus`).
    pub fn register_partner_session_binding(
        &self,
        token: impl Into<String>,
        binding: PartnerSessionBinding,
    ) {
        let tok = token.into();
        if let Some(sess) = self.lookup_bearer_session(&tok) {
            self.authz.register_partner_session(
                sess.session_id.as_str(),
                crate::partner_runtime::ActivePartnerContext {
                    partner_firm_id: binding.partner_firm_id.clone(),
                    staff_id: None,
                    staff_identity_id: sess.actor_id.to_string(),
                    org_id: sess.org_id.to_string(),
                    staff_epoch: i64::try_from(sess.staff_epoch).unwrap_or(i64::MAX),
                    assignment_epoch: binding.assignment_epoch,
                    engagement_epoch: binding.engagement_epoch,
                    lane_role: binding.lane_role,
                    assertion_expires_at_secs: None,
                },
            );
        }
        if let Ok(mut guard) = self.partner_session_bindings.lock() {
            guard.insert(tok, binding);
        }
    }

    /// Pauses or resumes cross-replica PG `NOTIFY` partner invalidation delivery (for §4.5 signal-loss deadline testing).
    pub fn set_partner_signal_delivery_paused(&self, paused: bool) {
        self.partner_signal_delivery_paused
            .store(paused, Ordering::Release);
        self.partner_epoch_cache.set_subscription_healthy(!paused);
        if paused {
            self.ws_hub.notify_partner_invalidation();
        }
    }

    /// Returns the partner epoch binding attached to `token`, if any.
    #[must_use]
    pub fn lookup_partner_session_binding(&self, token: &str) -> Option<PartnerSessionBinding> {
        self.partner_session_bindings
            .lock()
            .ok()
            .and_then(|g| g.get(token).cloned())
    }

    /// Registers a server-verified interactive [`HumanActorProof`] for `ai_forbidden` actions.
    pub fn register_human_actor_proof(&self, proof: HumanActorProof) {
        self.authz.register_legacy_mfa_evidence(&proof);
        if let Ok(mut guard) = self.human_actor_proofs.lock() {
            guard.insert(proof.proof_token.clone(), proof);
        }
    }

    /// Looks up a registered [`HumanActorProof`] by its proof token.
    #[must_use]
    pub fn lookup_human_actor_proof(&self, token: &str) -> Option<HumanActorProof> {
        self.human_actor_proofs
            .lock()
            .ok()
            .and_then(|g| g.get(token).cloned())
    }

    /// Sets the 5-state `.axlic` [`EntitlementMode`] for `org_id`.
    pub fn set_entitlement_mode(&self, org_id: &OrgId, mode: EntitlementMode) {
        if let Ok(mut g) = self.entitlement_modes.lock() {
            g.insert(org_id.to_string(), mode);
        }
    }

    /// Returns the active [`EntitlementMode`] for `org_id`.
    /// Fails closed to `ReadOnlyDeterministic` on production PG nodes when unverified.
    #[must_use]
    pub fn entitlement_mode_for(&self, org_id: &OrgId) -> EntitlementMode {
        if let Some(mode) = self
            .entitlement_modes
            .lock()
            .ok()
            .and_then(|g| g.get(org_id.as_str()).copied())
        {
            return mode;
        }
        if self.production_fail_closed.load(Ordering::Acquire) {
            EntitlementMode::ReadOnlyDeterministic
        } else {
            EntitlementMode::Active
        }
    }

    /// Atomically updates the lock-free Kill-Switch snapshot (`< 5 ms` Barrier 7).
    pub fn set_kill_switch(&self, snapshot: KillSwitchSnapshot) {
        self.kill_switch.store(Arc::new(snapshot));
    }

    /// Sets the active `policy_epoch` for `org_id`.
    pub fn set_policy_epoch(&self, org_id: &OrgId, epoch: u64) {
        if let Ok(mut g) = self.policy_epochs.lock() {
            g.insert(org_id.to_string(), epoch);
        }
    }

    /// Returns the active `policy_epoch` for `org_id` (defaults to `1`).
    #[must_use]
    pub fn current_policy_epoch(&self, org_id: &OrgId) -> u64 {
        self.policy_epochs
            .lock()
            .ok()
            .and_then(|g| g.get(org_id.as_str()).copied())
            .unwrap_or(1)
    }

    /// Increments `staff_epoch` for `actor_id` and instantly disconnects all active WS sessions!
    pub fn bump_staff_epoch(&self, actor_id: &ActorId) -> u64 {
        let new_epoch = if let Ok(mut g) = self.staff_epochs.lock() {
            let entry = g.entry(actor_id.to_string()).or_insert(1);
            *entry = entry.saturating_add(1);
            *entry
        } else {
            2
        };
        self.ws_hub.bump_staff_epoch(actor_id, new_epoch);
        let _ = self.authz.with_lock(|st| {
            st.staff_epochs.insert(actor_id.to_string(), new_epoch);
            Ok(())
        });
        new_epoch
    }

    /// Returns active `staff_epoch` for `actor_id` (defaults to `1`).
    #[must_use]
    pub fn current_staff_epoch(&self, actor_id: &ActorId) -> u64 {
        self.staff_epochs
            .lock()
            .ok()
            .and_then(|g| g.get(actor_id.as_str()).copied())
            .unwrap_or(1)
    }

    /// Registers or updates a `cp_partner_client_grant` projection for `L0` gateway MChD 003 checks.
    pub fn register_partner_grant(&self, grant: PartnerClientGrantRecord) {
        if let Ok(mut g) = self.partner_grants.lock() {
            g.insert(
                (grant.partner_firm_id.clone(), grant.org_id.to_string()),
                grant,
            );
        }
    }

    /// Looks up a registered in-memory `cp_partner_client_grant` for `(partner_firm_id, org_id)`.
    #[must_use]
    pub fn lookup_partner_grant(
        &self,
        partner_firm_id: &str,
        org_id: &OrgId,
    ) -> Option<PartnerClientGrantRecord> {
        self.partner_grants.lock().ok().and_then(|g| {
            g.get(&(partner_firm_id.to_owned(), org_id.to_string()))
                .cloned()
        })
    }

    /// Authoritatively resolves an `ACTIVE` `cp_partner_client_grant` for `(partner_firm_id, org_id)`.
    ///
    /// When a live Control Plane `PgPool` is attached to [`PlacementRouter`], reads directly from
    /// `aifina_cp.cp_partner_client_grant` (zero stale process-local cache: fresh servers honor
    /// persisted grants and Control Plane revocations take effect immediately). Falls back to
    /// `partner_grants` ONLY in standalone in-memory mode without a Control Plane pool.
    pub async fn resolve_partner_grant(
        &self,
        partner_firm_id: &str,
        org_id: &OrgId,
    ) -> Result<Option<PartnerClientGrantRecord>, ProblemDetails> {
        if let Some(router) = &self.placement_router
            && router.cp_pool().is_some()
        {
            let row = router
                .lookup_active_partner_client_grant(partner_firm_id, org_id.as_str())
                .await
                .map_err(|e| e.to_problem_details())?;
            return Ok(row.map(|r| PartnerClientGrantRecord {
                partner_firm_id: r.partner_firm_id,
                org_id: org_id.clone(),
                mchd_registry_guid: r.mchd_registry_guid,
                status: r.status,
                engagement_epoch: r.engagement_epoch,
            }));
        }
        Ok(self.lookup_partner_grant(partner_firm_id, org_id))
    }

    /// Returns `true` iff `org_id` currently has an `ACTIVE` partner grant (checked live against
    /// Control Plane DB when configured, else in-memory map).
    pub async fn has_active_partner_grant_for_org(&self, org_id: &OrgId) -> bool {
        if let Some(router) = &self.placement_router
            && router.cp_pool().is_some()
        {
            return router
                .has_active_partner_grant_for_org(org_id.as_str())
                .await
                .unwrap_or(false);
        }
        self.partner_grants.lock().ok().is_some_and(|g| {
            g.values()
                .any(|r| &r.org_id == org_id && r.status == "ACTIVE")
        })
    }

    /// Marks a server-verified session as running in `OverlaySandbox` mode (`axioma.sandbox`).
    pub fn set_session_sandbox(&self, session_id: &SessionId, sandbox: bool) {
        if let Ok(mut g) = self.sandbox_sessions.lock() {
            g.insert(session_id.to_string(), sandbox);
        }
    }

    /// Returns whether `session_id` is in server-verified `OverlaySandbox` mode (`false` by default).
    #[must_use]
    pub fn is_session_sandbox(&self, session_id: &SessionId) -> bool {
        self.sandbox_sessions
            .lock()
            .ok()
            .and_then(|g| g.get(session_id.as_str()).copied())
            .unwrap_or(false)
    }

    /// Records a treasurer signing fingerprint and emits + persists a [`TaxHygieneAdvisorySignal`]
    /// when a non-partner IP/fingerprint overlaps across formally independent legal entities.
    #[must_use]
    pub fn record_treasurer_sign_fingerprint(
        &self,
        obs: TreasurerSessionObservation,
    ) -> Option<TaxHygieneAdvisorySignal> {
        let signal = self.session_hygiene.record_observation(obs);
        if let Some(ref sig) = signal
            && let Ok(mut guard) = self.tax_hygiene_advisories.lock()
        {
            guard.push(sig.clone());
        }
        signal
    }

    /// Returns all owner-facing [`TaxHygieneAdvisorySignal`]s emitted during live signing.
    #[must_use]
    pub fn tax_hygiene_advisories(&self) -> Vec<TaxHygieneAdvisorySignal> {
        self.tax_hygiene_advisories
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Overrides the wall clock (in Unix epoch seconds) for deterministic TTL/lease tests.
    pub fn set_clock_override_epoch_secs(&self, epoch_secs: Option<i64>) {
        self.clock_override_secs
            .store(epoch_secs.unwrap_or(-1), Ordering::Release);
    }

    /// Returns the overridden clock value when active.
    #[must_use]
    pub fn clock_override_epoch_secs(&self) -> Option<i64> {
        let v = self.clock_override_secs.load(Ordering::Acquire);
        (v >= 0).then_some(v)
    }

    /// Flips `/readyz` readiness flag (`false` -> `503 Service Unavailable`).
    pub fn set_ready(&self, ready: bool) {
        self.ready.store(ready, Ordering::Release);
    }

    /// Returns current readiness status (requiring loaded `.axlic` verifying keys on production PG nodes).
    #[must_use]
    pub fn is_ready(&self) -> bool {
        if !self.ready.load(Ordering::Acquire) {
            return false;
        }
        if self.production_fail_closed.load(Ordering::Acquire) {
            return self
                .entitlement_store
                .as_ref()
                .is_some_and(|s| s.verifying_key_count() > 0);
        }
        true
    }

    /// Configures an in-transaction PostgreSQL `pg_sleep` hold for a specific organization
    /// (used in live E2E noisy-neighbor tests so slow Org A transactions are genuinely open in PG).
    pub fn set_org_pg_tx_slow_hold(&self, org_id: Option<(String, u32)>) {
        if let Ok(mut g) = self.pg_tx_slow_hold.lock() {
            *g = org_id;
        }
        self.active_slow_org_pg_tx.store(0, Ordering::SeqCst);
        self.peak_slow_org_pg_tx.store(0, Ordering::SeqCst);
    }

    /// Current count of open in-flight PG transactions for the configured slow org.
    #[must_use]
    pub fn active_slow_org_pg_tx(&self) -> usize {
        self.active_slow_org_pg_tx.load(Ordering::SeqCst)
    }

    /// Peak concurrent open PG transactions observed for the configured slow org.
    #[must_use]
    pub fn peak_slow_org_pg_tx(&self) -> usize {
        self.peak_slow_org_pg_tx.load(Ordering::SeqCst)
    }

    fn slow_hold_ms_for_org(&self, org_id: &str) -> Option<u32> {
        self.pg_tx_slow_hold.lock().ok().and_then(|g| {
            g.as_ref()
                .and_then(|(target, ms)| (target == org_id).then_some(*ms))
        })
    }

    fn record_slow_org_pg_tx_enter(&self) {
        let now_active = self.active_slow_org_pg_tx.fetch_add(1, Ordering::SeqCst) + 1;
        let mut prev_peak = self.peak_slow_org_pg_tx.load(Ordering::SeqCst);
        while now_active > prev_peak {
            match self.peak_slow_org_pg_tx.compare_exchange_weak(
                prev_peak,
                now_active,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => break,
                Err(actual) => prev_peak = actual,
            }
        }
    }

    fn record_slow_org_pg_tx_exit(&self) {
        self.active_slow_org_pg_tx.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Builds the complete hardened Axum 0.8 router with the strictly ordered 9-Barrier pipeline.
pub fn build_router(state: Arc<ApiState>) -> Router {
    Router::new()
        .route("/healthz", get(handle_healthz))
        .route("/readyz", get(handle_readyz))
        .route("/api/v1/openapi.json", get(handle_openapi_json))
        .route("/mcp/v1", any(handle_mcp_v1))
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
        .route("/api/v1/reports/export/xlsx", post(handle_export_xlsx))
        .route(
            "/api/v1/seams/finbridge/wakeup",
            post(handle_finbridge_wakeup),
        )
        .route(
            "/api/v1/seams/flexcrm/deals/{dealUuid}/invoices",
            get(handle_flexcrm_deal_invoices),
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
        .merge(crate::routes::partner::partner_router())
        .merge(crate::routes::personas::personas_router())
        .merge(crate::routes::pii_vault::pii_vault_router())
        .layer(from_fn_with_state(
            Arc::clone(&state),
            nine_barrier_pipeline,
        ))
        .layer(FencedWriteRetryLayer::new(Arc::clone(&state)))
        .with_state(state)
}

async fn handle_healthz() -> Response<Body> {
    jcs_json_response(
        StatusCode::OK,
        &HealthResponseDto {
            status: "ok".to_owned(),
            service: "aifina-server".to_owned(),
        },
        &[],
    )
}

async fn handle_readyz(State(state): State<Arc<ApiState>>) -> Response<Body> {
    if state.is_ready() {
        jcs_json_response(
            StatusCode::OK,
            &ReadinessResponseDto {
                ready: true,
                enable_migrations: state.config.enable_migrations,
                wasm_ready: true,
            },
            &[],
        )
    } else {
        jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "server is shutting down or not ready",
            )
            .with_status(503),
        )
    }
}

async fn handle_openapi_json() -> Response<Body> {
    let doc = build_canonical_openapi_document();
    jcs_json_response(StatusCode::OK, &doc, &[])
}

async fn handle_mcp_v1(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let req: McpJsonRpcRequest = match serde_json::from_value(pctx.parsed_body) {
        Ok(r) => r,
        Err(e) => {
            return jcs_problem_response(&ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("invalid JSON-RPC 2.0 MCP payload: {e}"),
            ));
        }
    };
    let now_secs = current_epoch_secs(&state);
    dispatch_stateless_mcp(&state, &pctx.tenant_ctx, req, now_secs).await
}

async fn handle_issue_ws_ticket(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let now = current_epoch_secs(&state);
    let ctx = &pctx.tenant_ctx;
    let partner_mandate = pctx
        .partner_context
        .as_ref()
        .map(|pc| crate::ws::WsPartnerMandate {
            partner_firm_id: pc.partner_firm_id.clone(),
            staff_epoch: pc.staff_epoch,
            assignment_epoch: pc.assignment_epoch,
            engagement_epoch: pc.engagement_epoch,
            lane_role: pc.lane_role,
            assertion_expires_at_secs: pc.assertion_expires_at_secs,
        })
        .or_else(|| {
            pctx.partner_binding
                .as_ref()
                .map(|b| crate::ws::WsPartnerMandate {
                    partner_firm_id: b.partner_firm_id.clone(),
                    staff_epoch: i64::try_from(ctx.staff_epoch).unwrap_or(i64::MAX),
                    assignment_epoch: b.assignment_epoch,
                    engagement_epoch: b.engagement_epoch,
                    lane_role: b.lane_role,
                    assertion_expires_at_secs: None,
                })
        });
    match state.ws_hub.issue_ticket_with_partner(
        ctx.org_id.clone(),
        ctx.actor_id.clone(),
        ctx.session_id.clone(),
        ctx.staff_epoch,
        now,
        partner_mandate,
    ) {
        Ok((ticket, expires_at)) => {
            let env = SuccessEnvelope {
                data: WsTicketResponseDto {
                    ticket,
                    expires_at_epoch_seconds: expires_at,
                    subprotocol: WS_INTENTS_SUBPROTOCOL.to_owned(),
                },
                meta: ResponseMeta {
                    request_id: ctx.correlation_id.to_string(),
                    cmd_receipt_id: None,
                    idempotency_replayed: false,
                    policy_epoch: ctx.policy_epoch,
                    next_cursor: None,
                },
            };
            jcs_json_response(StatusCode::CREATED, &env, &[])
        }
        Err(prob) => jcs_problem_response(&prob),
    }
}

async fn handle_ws_intents(
    State(state): State<Arc<ApiState>>,
    uri: Uri,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response<Body> {
    let now = current_epoch_secs(&state);
    let state_for_epoch = Arc::clone(&state);
    let state_for_clock = Arc::clone(&state);
    let rctx = crate::ws::WsRevocationContext {
        hub: Arc::clone(&state.ws_hub),
        check_local_epoch: Arc::new(move |actor| state_for_epoch.current_staff_epoch(actor)),
        clock_fn: Arc::new(move || current_epoch_secs(&state_for_clock)),
        partner_epoch_cache: Some(Arc::clone(&state.partner_epoch_cache)),
        partner_epoch_repo: state.partner_epoch_repo.clone(),
        partner_signal_delivery_paused: Some(Arc::clone(&state.partner_signal_delivery_paused)),
    };
    handle_ws_intents_upgrade(&uri, &headers, ws, rctx, now).await
}

async fn handle_org_current(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let min_wal_lsn = headers
        .get("X-Min-Wal-Lsn")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let filters = match min_wal_lsn {
        Some(lsn) => json!({ "minWalLsn": lsn }),
        None => json!({}),
    };
    let query = QueryRequest {
        view_key: "org.current".to_owned(),
        filters,
        cursor: None,
        limit: 1,
    };
    match state.semantic_query.execute(&pctx.tenant_ctx, query).await {
        Ok(page) => {
            let mut extra_headers: Vec<(&'static str, String)> = Vec::new();
            if let Some(route) = page.data.get("readRoute").and_then(Value::as_str) {
                extra_headers.push(("X-Read-Route", route.to_owned()));
            }
            if let Some(lsn) = page.data.get("walLsn").and_then(Value::as_str) {
                extra_headers.push(("X-Wal-Lsn", lsn.to_owned()));
            }
            let env = SuccessEnvelope {
                data: page.data,
                meta: ResponseMeta {
                    request_id: pctx.tenant_ctx.correlation_id.to_string(),
                    cmd_receipt_id: None,
                    idempotency_replayed: false,
                    policy_epoch: pctx.tenant_ctx.policy_epoch,
                    next_cursor: page.next_cursor,
                },
            };
            jcs_json_response(StatusCode::OK, &env, &extra_headers)
        }
        Err(prob) => jcs_problem_response(&prob),
    }
}

async fn handle_org_switch(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    dispatch_idempotent_command(state, pctx, "org.switch", StatusCode::OK, |body| {
        json!({
            "switched": true,
            "targetOrgId": body.get("orgId").or_else(|| body.get("org_id")).cloned().unwrap_or(Value::Null),
        })
    })
    .await
}

async fn handle_post_manual_memo(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    dispatch_idempotent_command(
        state,
        pctx,
        "ledger.post_manual_memo",
        StatusCode::CREATED,
        |_| Value::Null,
    )
    .await
}

async fn handle_red_storno(
    State(state): State<Arc<ApiState>>,
    AxumPath(entry_id): AxumPath<String>,
    Extension(mut pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    if aifina_core::JournalEntryId::parse(&entry_id).is_err()
        || !pctx.parsed_body.is_object()
        || pctx
            .parsed_body
            .get("entryId")
            .is_some_and(|id| id.as_str() != Some(entry_id.as_str()))
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "Invalid or conflicting journal entry ID",
            )
            .with_status(422),
        );
    }
    pctx.parsed_body["entryId"] = Value::String(entry_id);
    dispatch_idempotent_command(
        state,
        pctx,
        "ledger.red_storno",
        StatusCode::CREATED,
        |_| Value::Null,
    )
    .await
}

fn extract_client_fingerprint(headers: &HeaderMap, body: &Value) -> Option<String> {
    for hdr in [
        "X-Client-Fingerprint",
        "X-Device-Fingerprint",
        "X-Forwarded-For",
    ] {
        if let Some(val) = headers
            .get(hdr)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val.to_owned());
        }
    }
    body.get("clientFingerprint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn attach_tax_hygiene_advisory_headers(
    resp: &mut Response<Body>,
    signal: &TaxHygieneAdvisorySignal,
) {
    if let Ok(hv) = HeaderValue::from_str(&signal.signal_code) {
        resp.headers_mut().insert("X-Tax-Hygiene-Advisory", hv);
    }
    if let Ok(jcs) = canonicalize_jcs_string(signal)
        && let Ok(hv) = HeaderValue::from_str(&jcs)
    {
        resp.headers_mut().insert("X-Tax-Hygiene-Advisory-Json", hv);
    }
}

async fn handle_push_payment_draft(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    AxumPath(order_id): AxumPath<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let now_secs = current_epoch_secs(&state);
    let valid_human_proof = pctx.tenant_ctx.actor_kind == ActorKind::Human
        && pctx.human_actor_proof.as_ref().is_some_and(|proof| {
            proof.actor_user_id == pctx.tenant_ctx.actor_id
                && proof.session_id == pctx.tenant_ctx.session_id
                && proof.is_valid_at(now_secs)
        });
    if !valid_human_proof {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "bank.push_payment_order_draft requires a fresh, session-bound HumanActorProof from a human actor",
            )
            .with_correlation_id(pctx.tenant_ctx.correlation_id.to_string()),
        );
    }
    let fingerprint = extract_client_fingerprint(&headers, &pctx.parsed_body);
    let org_id = pctx.tenant_ctx.org_id.clone();
    let inn = pctx
        .parsed_body
        .get("inn")
        .and_then(Value::as_str)
        .or_else(|| {
            pctx.parsed_body
                .get("targets")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(|t| t.get("inn"))
                .and_then(Value::as_str)
        })
        .unwrap_or(org_id.as_str())
        .to_owned();
    let holding_perimeter_id = pctx
        .parsed_body
        .get("holdingPerimeterId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let is_l0_gateway =
        pctx.parsed_body.get("egressMode").and_then(Value::as_str) == Some("partner_l0_gateway");
    let state_for_hygiene = Arc::clone(&state);

    let mut resp = dispatch_idempotent_command(
        state,
        pctx,
        "bank.push_payment_order_draft",
        StatusCode::CREATED,
        move |_body| {
            json!({
                "orderId": order_id,
                "bankStatus": "for-sign",
                "autoDebit": false,
            })
        },
    )
    .await;

    if resp.status().is_success()
        && let Some(fp) = fingerprint
    {
        let has_active_partner_grant = is_l0_gateway
            || state_for_hygiene
                .has_active_partner_grant_for_org(&org_id)
                .await;
        if let Some(signal) =
            state_for_hygiene.record_treasurer_sign_fingerprint(TreasurerSessionObservation {
                client_fingerprint: fp,
                org_id,
                inn,
                has_active_partner_grant,
                holding_perimeter_id,
            })
        {
            attach_tax_hygiene_advisory_headers(&mut resp, &signal);
        }
    }
    resp
}

async fn handle_batch_sign_payments(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let target_count = pctx
        .parsed_body
        .get("targets")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let fingerprint = extract_client_fingerprint(&headers, &pctx.parsed_body);
    let org_id = pctx.tenant_ctx.org_id.clone();
    let inn = pctx
        .parsed_body
        .get("targets")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|t| t.get("inn"))
        .and_then(Value::as_str)
        .unwrap_or(org_id.as_str())
        .to_owned();
    let holding_perimeter_id = pctx
        .parsed_body
        .get("holdingPerimeterId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let is_l0_gateway =
        pctx.parsed_body.get("egressMode").and_then(Value::as_str) == Some("partner_l0_gateway");
    let state_for_hygiene = Arc::clone(&state);

    let mut resp = dispatch_idempotent_command(
        state,
        pctx,
        "bank.batch_sign_payment_orders",
        StatusCode::CREATED,
        move |_body| {
            json!({
                "batchSigned": true,
                "targetCount": target_count,
                "autoDebit": false,
            })
        },
    )
    .await;

    if resp.status().is_success()
        && let Some(fp) = fingerprint
    {
        let has_active_partner_grant = is_l0_gateway
            || state_for_hygiene
                .has_active_partner_grant_for_org(&org_id)
                .await;
        if let Some(signal) =
            state_for_hygiene.record_treasurer_sign_fingerprint(TreasurerSessionObservation {
                client_fingerprint: fp,
                org_id,
                inn,
                has_active_partner_grant,
                holding_perimeter_id,
            })
        {
            attach_tax_hygiene_advisory_headers(&mut resp, &signal);
        }
    }
    resp
}

async fn handle_submit_statutory_report(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let declaration_code = pctx
        .parsed_body
        .get("declarationCode")
        .and_then(Value::as_str)
        .unwrap_or("KND_1151001")
        .to_owned();
    dispatch_idempotent_command(
        state,
        pctx,
        "statutory.submit_report",
        StatusCode::CREATED,
        move |_body| {
            json!({
                "submitted": true,
                "declarationCode": declaration_code,
            })
        },
    )
    .await
}

async fn handle_finbridge_wakeup(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    dispatch_idempotent_command(
        state,
        pctx,
        "seams.finbridge.wakeup",
        StatusCode::OK,
        |body| {
            json!({
                "acknowledged": true,
                "cursorSeq": body.get("cursorSeq").cloned().unwrap_or_else(|| json!("0")),
            })
        },
    )
    .await
}

async fn handle_flexcrm_deal_invoices(
    AxumPath(deal_uuid): AxumPath<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let env = SuccessEnvelope {
        data: json!({
            "dealUuid": deal_uuid,
            "orgId": pctx.tenant_ctx.org_id.to_string(),
            "role": pctx.tenant_ctx.active_role_id,
            "invoices": [],
        }),
        meta: ResponseMeta {
            request_id: pctx.tenant_ctx.correlation_id.to_string(),
            cmd_receipt_id: None,
            idempotency_replayed: false,
            policy_epoch: pctx.tenant_ctx.policy_epoch,
            next_cursor: None,
        },
    };
    jcs_json_response(StatusCode::OK, &env, &[])
}

/// RAII guard ensuring `active_tx_count` is decremented and that any claim which entered
/// side-effect dispatch (`Committing`) transitions to non-stealable `Ambiguous` on drop/cancel
/// (NEVER deleting the claim, so a retry cannot duplicate a potentially committed financial write).
struct ActiveTxCommitGuard {
    state: Arc<ApiState>,
    org_id: String,
    command_key: String,
    idempotency_key: String,
    lease_token: String,
    mark_ambiguous_on_drop: bool,
}

impl ActiveTxCommitGuard {
    fn enter(
        state: Arc<ApiState>,
        org_id: String,
        claim: &crate::middleware::ActiveIdempotencyClaim,
    ) -> Self {
        state.active_tx_count.fetch_add(1, Ordering::AcqRel);
        Self {
            state,
            org_id,
            command_key: claim.command_key.clone(),
            idempotency_key: claim.idempotency_key.clone(),
            lease_token: claim.lease_token.clone(),
            mark_ambiguous_on_drop: false,
        }
    }

    fn arm_ambiguous(&mut self) {
        self.mark_ambiguous_on_drop = true;
    }

    fn disarm(&mut self) {
        self.mark_ambiguous_on_drop = false;
    }
}

impl Drop for ActiveTxCommitGuard {
    fn drop(&mut self) {
        if self.mark_ambiguous_on_drop {
            self.state.idempotency.mark_ambiguous(
                &self.org_id,
                &self.command_key,
                &self.idempotency_key,
                &self.lease_token,
            );
        }
        self.state.active_tx_count.fetch_sub(1, Ordering::AcqRel);
    }
}

async fn handle_export_xlsx(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let Some(claim) = pctx.idempotency_claim.clone() else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "Idempotency-Key required for streaming_artifact export",
        ));
    };
    let mut tx_guard = ActiveTxCommitGuard::enter(
        Arc::clone(&state),
        pctx.tenant_ctx.org_id.to_string(),
        &claim,
    );

    let title = pctx
        .parsed_body
        .get("sheetTitle")
        .and_then(Value::as_str)
        .unwrap_or("Report");
    let artifact_bytes = format!(
        "AIFINA_XLSX_ARTIFACT_V1:{}:{title}:0123456789ABCDEF",
        pctx.tenant_ctx.org_id
    )
    .into_bytes();
    let content_type = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

    // Acquire exclusive TX2 CAS lock BEFORE writing custody artifact!
    if let Some(router) = &state.placement_router {
        if let Err(err) = router
            .begin_commit_idempotency_tx2(
                &pctx.tenant_ctx,
                &state.admission_control,
                pctx.held_shared_pod_permit,
                &claim.idempotency_key,
                &claim.lease_token,
            )
            .await
        {
            return map_pg_store_error_to_response(&err);
        }
    } else if let Err(prob) = state.idempotency.begin_commit_cas(
        pctx.tenant_ctx.org_id.as_str(),
        &claim.command_key,
        &claim.idempotency_key,
        &claim.lease_token,
    ) {
        return jcs_problem_response(&prob);
    }
    tx_guard.arm_ambiguous();

    let put_res = with_pg_custody_context(
        pctx.tenant_ctx.clone(),
        pctx.held_shared_pod_permit,
        state.custody.put_immutable_blob(
            &pctx.tenant_ctx.org_id,
            &artifact_bytes,
            content_type,
            &claim.idempotency_key,
        ),
    )
    .await;
    let put = match put_res {
        Ok(p) => p,
        Err(prob) => {
            if let Some(router) = &state.placement_router {
                let _ = router
                    .mark_idempotency_ambiguous(
                        &pctx.tenant_ctx,
                        &state.admission_control,
                        pctx.held_shared_pod_permit,
                        &claim.idempotency_key,
                        &claim.lease_token,
                    )
                    .await;
                tx_guard.disarm();
            }
            return jcs_problem_response(&prob);
        }
    };

    let desc = StreamingArtifactDescriptor {
        blob_ref: put.blob_ref,
        sha256: put.sha256_hex,
        content_length: put.size_bytes,
        content_type: content_type.to_owned(),
        pinned_watermark: format!("wm_{}", pctx.tenant_ctx.policy_epoch),
    };

    let mut export_wal_lsn: Option<String> = None;
    if let Some(router) = &state.placement_router {
        let outcome_jcs =
            match canonicalize_jcs_string(&StoredReceiptOutcome::StreamingArtifact(desc.clone())) {
                Ok(s) => s,
                Err(e) => {
                    return jcs_problem_response(&ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        format!("failed to serialize streaming artifact descriptor: {e}"),
                    ));
                }
            };
        match router
            .complete_idempotency_tx2_cas(
                &pctx.tenant_ctx,
                &state.admission_control,
                pctx.held_shared_pod_permit,
                &claim.idempotency_key,
                &claim.lease_token,
                200,
                &outcome_jcs,
            )
            .await
        {
            Ok((_receipt_id, post_commit_lsn)) => {
                export_wal_lsn = Some(post_commit_lsn);
            }
            Err(err) => {
                return map_pg_store_error_to_response(&err);
            }
        }
    } else if let Err(prob) = state.idempotency.commit_cas(
        pctx.tenant_ctx.org_id.as_str(),
        &claim.command_key,
        &claim.idempotency_key,
        &claim.lease_token,
        StoredReceiptOutcome::StreamingArtifact(desc.clone()),
    ) {
        return jcs_problem_response(&prob);
    }
    tx_guard.disarm();
    drop(tx_guard);

    if let Some(rh) = headers.get(RANGE).and_then(|v| v.to_str().ok())
        && let Some((start, end)) = parse_single_byte_range(rh, desc.content_length)
    {
        let start_u = usize::try_from(start).unwrap_or(0);
        let end_u = usize::try_from(end).unwrap_or(0);
        let slice = artifact_bytes[start_u..=end_u].to_vec();
        let mut builder = Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(CONTENT_TYPE, content_type)
            .header(ACCEPT_RANGES, "bytes")
            .header(
                CONTENT_RANGE,
                format!("bytes {start}-{end}/{}", desc.content_length),
            )
            .header(CONTENT_LENGTH, slice.len().to_string())
            .header("X-Idempotency-Replayed", "false")
            .header("X-Pinned-Watermark", &desc.pinned_watermark)
            .header("X-Artifact-Sha256", &desc.sha256);
        if let Some(ref lsn) = export_wal_lsn {
            builder = builder.header("X-Wal-Lsn", lsn);
        }
        return builder
            .body(Body::from(slice))
            .unwrap_or_else(|_| Response::new(Body::empty()));
    }

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, content_type)
        .header(ACCEPT_RANGES, "bytes")
        .header(CONTENT_LENGTH, artifact_bytes.len().to_string())
        .header("X-Idempotency-Replayed", "false")
        .header("X-Pinned-Watermark", &desc.pinned_watermark)
        .header("X-Artifact-Sha256", &desc.sha256);
    if let Some(ref lsn) = export_wal_lsn {
        builder = builder.header("X-Wal-Lsn", lsn);
    }
    builder
        .body(Body::from(artifact_bytes))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

fn map_pg_store_error_to_response(err: &PgStoreError) -> Response<Body> {
    let prob = err.to_problem_details();
    let retry_after = match err {
        PgStoreError::OrgRateLimited => Some(1),
        PgStoreError::IdempotencyInProgress(_) => {
            Some(crate::idempotency::IN_PROGRESS_RETRY_AFTER_SECONDS)
        }
        _ => None,
    };
    jcs_problem_response_with_headers(&prob, retry_after, None)
}

pub(crate) async fn dispatch_idempotent_command<F>(
    state: Arc<ApiState>,
    pctx: PipelineRequestContext,
    logical_cmd: &str,
    success_status: StatusCode,
    build_data: F,
) -> Response<Body>
where
    F: FnOnce(&Value) -> Value,
{
    let Some(claim) = pctx.idempotency_claim.clone() else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "missing idempotency lease claim",
        ));
    };

    let mut tx_guard = ActiveTxCommitGuard::enter(
        Arc::clone(&state),
        pctx.tenant_ctx.org_id.to_string(),
        &claim,
    );
    let delay_ms = state.simulated_handler_delay_ms.load(Ordering::Acquire);
    if delay_ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
    }

    let data = build_data(&pctx.parsed_body);
    let orig_env = SuccessEnvelope {
        data,
        meta: ResponseMeta {
            request_id: pctx.tenant_ctx.correlation_id.to_string(),
            cmd_receipt_id: Some(claim.cmd_receipt_id.to_string()),
            idempotency_replayed: false,
            policy_epoch: pctx.tenant_ctx.policy_epoch,
            next_cursor: None,
        },
    };
    // Freeze the exact canonical RFC 8785 JCS body once and serve it verbatim on BOTH the
    // initial response (`X-Idempotency-Replayed: false`) and every replay (`X-Idempotency-Replayed: true`)
    // so original and replayed response bodies are strictly byte-for-byte identical.
    let frozen_jcs = match canonicalize_jcs_string(&orig_env) {
        Ok(s) => s,
        Err(e) => {
            return jcs_problem_response(&ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("failed to canonicalize idempotent receipt response as JCS: {e}"),
            ));
        }
    };

    let cmd_env = CommandEnvelope {
        command_key: logical_cmd.to_owned(),
        idempotency_key: claim.idempotency_key.clone(),
        payload: pctx.parsed_body.clone(),
    };

    // Production PostgreSQL path: ALWAYS invoke the configured `CommandBus` (never bypassing
    // domain validation/rejections or custom bus wrappers!). When `PgCommandBus` (or a wrapper
    // delegating to it) runs under `HttpTx2Bridge`, it executes ONE atomic PG TX2 co-committing
    // `sys_outbox` + `cmd_receipt` `lease_token` CAS + post-commit WAL LSN capture. If a custom
    // non-PG `CommandBus` succeeds without committing TX2, fall through to atomic PG TX2 commit.
    if let Some(router) = &state.placement_router {
        let slow_hold_ms = state.slow_hold_ms_for_org(pctx.tenant_ctx.org_id.as_str());
        let state_for_hook = Arc::clone(&state);
        let tx_hook: Option<PgTx2Hook> = slow_hold_ms.map(|ms| {
            let st_outer = Arc::clone(&state_for_hook);
            let hook: PgTx2Hook = Arc::new(move |tx| {
                let st = Arc::clone(&st_outer);
                Box::pin(async move {
                    st.record_slow_org_pg_tx_enter();
                    let sleep_res = tx.sleep_ms_in_tx(ms).await;
                    st.record_slow_org_pg_tx_exit();
                    sleep_res?;
                    Ok(())
                })
            });
            hook
        });

        let bridge = HttpTx2Bridge::new(
            pctx.tenant_ctx.org_id.as_str().to_owned(),
            claim.idempotency_key.clone(),
            claim.lease_token.clone(),
            i32::from(success_status.as_u16()),
            frozen_jcs.clone(),
            pctx.held_shared_pod_permit,
            tx_hook.clone(),
        );

        let bus_res = with_http_tx2_bridge(
            bridge.clone(),
            with_human_proof_ctx(
                pctx.human_actor_proof.clone(),
                state.command_bus.dispatch(&pctx.tenant_ctx, cmd_env),
            ),
        )
        .await;

        if let Err(prob) = bus_res {
            let is_fenced = prob.code == "aifina.sys.placement_fenced";
            if !is_fenced && bridge.take_committed().is_none() {
                let _ = router
                    .release_idempotency_lease_tx1(
                        &pctx.tenant_ctx,
                        &state.admission_control,
                        pctx.held_shared_pod_permit,
                        &claim.idempotency_key,
                        &claim.lease_token,
                    )
                    .await;
            }
            let retry_after = if prob.code == "aifina.infra.rate_limited" {
                Some(1)
            } else if prob.code == "aifina.idempotency.command_in_progress" {
                Some(crate::idempotency::IN_PROGRESS_RETRY_AFTER_SECONDS)
            } else {
                None
            };
            let mut resp = jcs_problem_response_with_headers(&prob, retry_after, None);
            if is_fenced {
                resp.extensions_mut().insert(FencedRetryableHint {
                    org_id: pctx.tenant_ctx.org_id.to_string(),
                    tenant_ctx: Some(pctx.tenant_ctx),
                    preserved_claim: Some(claim),
                    held_shared_pod_permit: pctx.held_shared_pod_permit,
                });
            }
            return resp;
        }

        let is_journal = aifina_ledger::adapters::journal::ability(logical_cmd).is_some()
            || aifina_ledger::adapters::settlement::ability(logical_cmd).is_some()
            || aifina_ledger::adapters::periods::routing_ability(logical_cmd).is_some()
            || aifina_ledger::adapters::month_close::ability(logical_cmd).is_some()
            || aifina_store_pg::adapters::tax::command_ability(logical_cmd).is_some()
            || aifina_store_pg::adapters::ru_vat::command_ability(logical_cmd).is_some();
        let mut frozen_jcs = frozen_jcs;
        let post_commit_lsn = if let Some((_receipt_id, lsn)) = bridge.take_committed() {
            if is_journal {
                let Ok(receipt) = bus_res else {
                    return jcs_problem_response(
                        &ProblemDetails::from_code(
                            "aifina.ledger.invalid_receipt",
                            "invalid journal receipt",
                        )
                        .with_status(500),
                    );
                };
                frozen_jcs = match canonicalize_jcs_string(&receipt.data) {
                    Ok(body) => body,
                    Err(_) => {
                        return jcs_problem_response(
                            &ProblemDetails::from_code(
                                "aifina.ledger.invalid_receipt",
                                "invalid journal receipt",
                            )
                            .with_status(500),
                        );
                    }
                };
            }
            lsn
        } else {
            if is_journal {
                return jcs_problem_response(
                    &ProblemDetails::from_code(
                        "aifina.ledger.storage_error",
                        "Journal receipt transaction unavailable",
                    )
                    .with_status(503),
                );
            }
            let payload_jcs = match canonicalize_jcs_string(&pctx.parsed_body) {
                Ok(s) => s,
                Err(e) => {
                    return jcs_problem_response(&ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("failed to canonicalize command payload as RFC 8785 JCS: {e}"),
                    ));
                }
            };
            let event = OutboxEvent {
                event_id: CommandReceiptId::generate().into(),
                org_id: pctx.tenant_ctx.org_id.clone(),
                topic: logical_cmd.to_owned(),
                payload_jcs,
                occurred_at_utc_ms: jiff::Timestamp::now().as_millisecond(),
            };
            let hook_for_fallback = tx_hook;
            match router
                .execute_atomic_idempotent_write(
                    &pctx.tenant_ctx,
                    &state.admission_control,
                    pctx.held_shared_pod_permit,
                    &claim.idempotency_key,
                    &claim.lease_token,
                    i32::from(success_status.as_u16()),
                    &frozen_jcs,
                    event,
                    move |tx| {
                        let hook = hook_for_fallback.clone();
                        Box::pin(async move {
                            if let Some(h) = hook {
                                h(tx).await?;
                            }
                            Ok(())
                        })
                    },
                )
                .await
            {
                Ok((_receipt_id, lsn)) => lsn,
                Err(err) => {
                    let is_fenced = matches!(err, PgStoreError::PlacementFenced(_));
                    let mut resp = map_pg_store_error_to_response(&err);
                    if is_fenced {
                        resp.extensions_mut().insert(FencedRetryableHint {
                            org_id: pctx.tenant_ctx.org_id.to_string(),
                            tenant_ctx: Some(pctx.tenant_ctx),
                            preserved_claim: Some(claim),
                            held_shared_pod_permit: pctx.held_shared_pod_permit,
                        });
                    }
                    return resp;
                }
            }
        };

        tx_guard.disarm();
        drop(tx_guard);
        state
            .committed_business_writes
            .fetch_add(1, Ordering::AcqRel);
        return Response::builder()
            .status(success_status)
            .header(CONTENT_TYPE, crate::wire::JSON_CONTENT_TYPE)
            .header("X-Idempotency-Replayed", "false")
            .header("X-Wal-Lsn", post_commit_lsn)
            .body(Body::from(frozen_jcs.into_bytes()))
            .unwrap_or_else(|_| Response::new(Body::empty()));
    }

    if state.production_fail_closed.load(Ordering::Acquire)
        && (aifina_ledger::adapters::journal::ability(logical_cmd).is_some()
            || aifina_ledger::adapters::settlement::ability(logical_cmd).is_some()
            || aifina_ledger::adapters::periods::routing_ability(logical_cmd).is_some())
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.ledger.storage_error",
                "Journal receipt transaction unavailable",
            )
            .with_status(503),
        );
    }
    // In-memory test/standalone path: Acquire exclusive TX2 CAS lock STRICTLY BEFORE dispatching
    // any business command so a stale worker whose lease expired and was stolen can NEVER apply
    // a duplicate financial write!
    if let Err(prob) = state.idempotency.begin_commit_cas(
        pctx.tenant_ctx.org_id.as_str(),
        &claim.command_key,
        &claim.idempotency_key,
        &claim.lease_token,
    ) {
        return jcs_problem_response(&prob);
    }
    tx_guard.arm_ambiguous();

    if let Err(prob) = with_human_proof_ctx(
        pctx.human_actor_proof.clone(),
        state.command_bus.dispatch(&pctx.tenant_ctx, cmd_env),
    )
    .await
    {
        return jcs_problem_response(&prob);
    }

    let commit_res = state.idempotency.commit_cas(
        pctx.tenant_ctx.org_id.as_str(),
        &claim.command_key,
        &claim.idempotency_key,
        &claim.lease_token,
        StoredReceiptOutcome::UnaryJson {
            status_code: success_status.as_u16(),
            cached_response_jcs: frozen_jcs.clone(),
        },
    );

    match commit_res {
        Ok(_receipt_id) => {
            tx_guard.disarm();
            drop(tx_guard);
            state
                .committed_business_writes
                .fetch_add(1, Ordering::AcqRel);
            Response::builder()
                .status(success_status)
                .header(CONTENT_TYPE, crate::wire::JSON_CONTENT_TYPE)
                .header("X-Idempotency-Replayed", "false")
                .body(Body::from(frozen_jcs.into_bytes()))
                .unwrap_or_else(|_| Response::new(Body::empty()))
        }
        Err(prob) => jcs_problem_response(&prob),
    }
}

/// Default in-memory [`CommandBus`] validating CQRS wiring.
struct DefaultInMemoryCommandBus;

impl CommandBus for DefaultInMemoryCommandBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            if cmd.command_key == "bank.batch_sign_payment_orders"
                || cmd.payload.get("targets").is_some()
            {
                let raw_targets = cmd
                    .payload
                    .get("targets")
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        ProblemDetails::from_code(
                            "aifina.validation.invalid_payload",
                            "batch signing requires a non-empty `targets` array",
                        )
                    })?;
                let mut targets = Vec::with_capacity(raw_targets.len());
                for (idx, item) in raw_targets.iter().enumerate() {
                    let inn = item
                        .get("inn")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            ProblemDetails::from_code(
                                "aifina.validation.invalid_payload",
                                format!("targets[{idx}] missing string field `inn`"),
                            )
                        })?
                        .to_owned();
                    let target_org = match item.get("legalEntityId").and_then(Value::as_str) {
                        Some(raw_org) => OrgId::parse(raw_org).map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.validation.invalid_payload",
                                format!("targets[{idx}] invalid legalEntityId: {e}"),
                            )
                        })?,
                        None => ctx.org_id.clone(),
                    };
                    targets.push(SignableTarget {
                        org_id: target_org,
                        inn,
                        document_id: item
                            .get("documentId")
                            .and_then(Value::as_str)
                            .unwrap_or("doc_unknown")
                            .to_owned(),
                        document_kind: item
                            .get("documentKind")
                            .and_then(Value::as_str)
                            .unwrap_or("payment_order")
                            .to_owned(),
                    });
                }
                TaxHygieneArt86Guard::assert_single_org_batch_sign(
                    &targets,
                    SodGovernanceMode::ControlledMatrix,
                    &ctx.active_role_id,
                )?;
            }
            Ok(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 201,
                data: cmd.payload,
                idempotency_replayed: false,
            })
        })
    }
}

/// Default in-memory [`SemanticQuery`] validating CQRS read wiring.
struct DefaultInMemorySemanticQuery;

impl SemanticQuery for DefaultInMemorySemanticQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            Ok(QueryPage {
                data: json!({
                    "orgId": ctx.org_id.to_string(),
                    "tenantId": ctx.tenant_id.to_string(),
                    "activeRoleId": ctx.active_role_id,
                    "policyEpoch": ctx.policy_epoch,
                    "viewKey": query.view_key,
                }),
                next_cursor: None,
            })
        })
    }
}

type CustodyBlobMap = HashMap<(String, String), (Vec<u8>, String)>;
type CustodyHoldMap = HashMap<(String, String), (CustodyHoldMode, i64)>;

/// In-memory content-addressed WORM [`FileCustodyPort`] supporting `streaming_artifact` and 423 Legal Hold.
#[derive(Default)]
pub struct InMemoryFileCustody {
    blobs: Mutex<CustodyBlobMap>,
    holds: Mutex<CustodyHoldMap>,
}

impl FileCustodyPort for InMemoryFileCustody {
    fn put_immutable_blob<'a>(
        &'a self,
        org_id: &'a OrgId,
        bytes: &'a [u8],
        _content_type: &'a str,
        _idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        let org = org_id.to_string();
        let data = bytes.to_vec();
        Box::pin(async move {
            let sha = hex::encode(Sha256::digest(&data));
            let blob_ref = CustodyBlobRef(format!("vault://sha256/{sha}"));
            let size_bytes = u64::try_from(data.len()).unwrap_or(0);
            let mut guard = self.blobs.lock().map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "custody lock poisoned",
                )
            })?;
            let key = (org, blob_ref.0.clone());
            let deduplicated = guard.contains_key(&key);
            guard.entry(key).or_insert((data, sha.clone()));
            Ok(CustodyPutReceipt {
                blob_ref,
                sha256_hex: sha,
                size_bytes,
                deduplicated,
            })
        })
    }

    fn get_blob_stream<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        range_start: Option<u64>,
        range_end_inclusive: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        let key = (org_id.to_string(), blob_ref.0.clone());
        Box::pin(async move {
            let guard = self.blobs.lock().map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "custody lock poisoned",
                )
            })?;
            let Some((data, _)) = guard.get(&key) else {
                return Err(ProblemDetails::from_code(
                    "aifina.resource.not_found",
                    format!("custody blob `{}` not found", key.1),
                ));
            };
            if let (Some(s), Some(e)) = (range_start, range_end_inclusive) {
                let s_idx = usize::try_from(s).unwrap_or(0);
                let e_idx = usize::try_from(e)
                    .unwrap_or(0)
                    .min(data.len().saturating_sub(1));
                if s_idx > e_idx || s_idx >= data.len() {
                    return Ok(Vec::new());
                }
                return Ok(data[s_idx..=e_idx].to_vec());
            }
            Ok(data.clone())
        })
    }

    fn apply_retention_hold<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        mode: CustodyHoldMode,
        retain_until_epoch_seconds: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        let key = (org_id.to_string(), blob_ref.0.clone());
        let bref = blob_ref.clone();
        Box::pin(async move {
            let mut guard = self.holds.lock().map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "custody lock poisoned",
                )
            })?;
            guard.insert(key, (mode, retain_until_epoch_seconds));
            Ok(CustodyHoldReceipt {
                blob_ref: bref,
                mode,
                retain_until_epoch_seconds,
                locked_http_423: true,
            })
        })
    }

    fn verify_custody_integrity<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>> {
        let key = (org_id.to_string(), blob_ref.0.clone());
        let bref = blob_ref.clone();
        Box::pin(async move {
            let guard = self.blobs.lock().map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "custody lock poisoned",
                )
            })?;
            let Some((data, expected)) = guard.get(&key) else {
                return Err(ProblemDetails::from_code(
                    "aifina.resource.not_found",
                    "custody blob not found",
                ));
            };
            let actual = hex::encode(Sha256::digest(data));
            Ok(CustodyIntegrityVerdict {
                blob_ref: bref,
                intact: actual == *expected,
                expected_sha256_hex: expected.clone(),
                actual_sha256_hex: actual,
            })
        })
    }

    fn delete_blob<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let key = (org_id.to_string(), blob_ref.0.clone());
        Box::pin(async move {
            if let Ok(holds) = self.holds.lock()
                && holds.contains_key(&key)
            {
                return Err(ProblemDetails::from_code(
                    "aifina.archive.legal_hold_locked",
                    format!("blob `{}` is protected by 402-FZ WORM/Legal Hold", key.1),
                ));
            }
            if let Ok(mut blobs) = self.blobs.lock() {
                blobs.remove(&key);
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
