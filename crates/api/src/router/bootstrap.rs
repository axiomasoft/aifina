use super::{
    ApiConfig, ApiState,
    authority::BootAuthority,
    defaults::{DefaultInMemoryCommandBus, DefaultInMemorySemanticQuery, InMemoryFileCustody},
};
use crate::authz_cqrs::AuthzCommandBus;
use crate::authz_queries::AuthzSemanticQuery;
use crate::authz_runtime::AuthzRuntime;
use crate::idempotency::IdempotencyCoordinator;
use crate::middleware::KillSwitchSnapshot;
use crate::pii_vault_runtime::PiiVaultRuntime;
use crate::sdk_host::SdkDomainStoreMode;
use crate::tenancy::SessionHygieneTracker;
use crate::wire::JtiReplayStore;
use crate::ws::WsIntentHub;
use aifina_core::{OrgId, ProblemDetails, TenantId};
use aifina_org::pii_vault::PiiLedgerSanitizerMiddleware;
use aifina_ports::{FileCustodyPort, SemanticQuery};
use aifina_store_pg::{
    PerOrgTokenBucket, PgEntitlementStore, PgFileCustody, PlacementRouter, ResumableCasStore,
    WorkerPool,
};
use arc_swap::ArcSwap;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;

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
        Self::standalone(config, shutdown_token, SdkDomainStoreMode::standalone()).unwrap_or_else(
            |e| {
                tracing::error!(code = %e.code, detail = %e.detail, "sdk_runtime init failed");
                std::process::abort()
            },
        )
    }

    /// Bind an encrypted local host. Read-only attachment checks the schema without DDL.
    pub async fn with_sqlite_host(
        config: ApiConfig,
        host: Arc<aifina_store_sqlite::standalone_db_opener::SqliteLifecycleHost>,
        read_only: bool,
        shutdown_token: CancellationToken,
    ) -> Result<Self, ProblemDetails> {
        use aifina_store_sqlite::sdk_adapters::SqliteSdkAdapterBundle;
        let bundle = if read_only {
            SqliteSdkAdapterBundle::attach_existing(host).await?
        } else {
            SqliteSdkAdapterBundle::from_host(host)?
        };
        Self::standalone(
            config,
            shutdown_token,
            SdkDomainStoreMode::SqlitePersistent(bundle),
        )
    }

    fn standalone(
        config: ApiConfig,
        shutdown_token: CancellationToken,
        store_mode: SdkDomainStoreMode,
    ) -> Result<Self, ProblemDetails> {
        aifina_core::ensure_product_catalog_registered();
        let ws_hub = Arc::new(WsIntentHub::new(
            config.ws_ring_capacity,
            shutdown_token.clone(),
        ));
        let authz = AuthzRuntime::default();
        let clock_override = Arc::new(AtomicI64::new(-1));
        let clock_fn = make_clock_fn(Arc::clone(&clock_override));
        let raw_bus: Arc<dyn CommandBus> = Arc::new(DefaultInMemoryCommandBus);
        let raw_query: Arc<dyn SemanticQuery> = Arc::new(DefaultInMemorySemanticQuery);
        let custody: Arc<dyn FileCustodyPort> = Arc::new(InMemoryFileCustody::default());
        let pii_vault = Arc::new(PiiVaultRuntime::new_standalone_sqlite());
        let sdk_runtime = Arc::new(crate::sdk_host::ApiSdkRuntime::build_with_options(
            authz.clone(),
            Arc::clone(&clock_fn),
            Arc::clone(&ws_hub),
            Arc::clone(&custody),
            Arc::clone(&pii_vault),
            aifina_sdk::AifinaRuntimeConfig::default(),
            &config.sdk_composition,
            store_mode,
        )?);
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
        Ok(Self {
            edo: None,
            signing_devices: None,
            ukep: None,
            assistant: None,
            finbridge: Vec::new(),
            bank: None,
            draft_handoffs: Default::default(),
            bank_workers: Default::default(),
            bank_shutdown: shutdown_token,
            edo_registry: Arc::new(erp_sdk_edo::EdoOperatorRegistry::with_builtins()),
            bank_registry: Arc::new(erp_sdk_banking::BankProviderRegistry::new()),
            submission_registry: Arc::new(erp_sdk_submission::SubmissionGatewayRegistry::new()),
            signing_port: None,
            mandate_verifier: None,
            signature_upgrade: None,
            config,
            ready: AtomicBool::new(true),
            active_tx_count: AtomicU64::new(0),
            kill_switch: ArcSwap::from_pointee(KillSwitchSnapshot::default()),
            reghub_killswitch: ArcSwap::from_pointee(
                aifina_reghub::FourBarrierKillSwitchCoordinator::new(HashMap::new()),
            ),
            reghub_capabilities: None,
            authz,
            pii_vault,
            idempotency: IdempotencyCoordinator::new(),
            action_attempts: Default::default(),
            org_archive: Default::default(),
            ukep_prepare_disabled: AtomicBool::new(
                std::env::var("AIFINA_UKEP_PREPARE_DISABLED").as_deref() == Ok("1"),
            ),
            edo_send_disabled: AtomicBool::new(false),
            edo_last_exchange: Mutex::new(std::collections::BTreeMap::new()),
            ws_hub,
            sdk_runtime,
            jti_replay_store: JtiReplayStore::default(),
            sibling: Default::default(),
            sibling_verifying_keys: HashMap::new(),
            wire_verifying_keys: HashMap::new(),
            wire_key_bindings: HashMap::new(),
            default_tenant_id: TenantId::from_parts(1_700_000_000_000, 0, 1),
            default_org_id: OrgId::from_parts(1_700_000_000_000, 0, 1),
            command_bus,
            semantic_query,
            custody,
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
            oidc_jwks: Arc::new(crate::oidc_jwks::Ed25519JwksVerifier::default()),
            bff_sessions: Arc::new(super::bff_auth::BffSessionStore::default()),
            auth_epochs: Arc::new(super::bff_auth::DistributedAuthEpochCache::default()),
            active_session_personas: Mutex::new(HashMap::new()),
            #[cfg(test)]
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
            month_close_write_enabled: AtomicBool::new(true),
            regcontent_apply_enabled: AtomicBool::new(true),
            return_create_enabled: AtomicBool::new(true),
            return_submit_enabled: AtomicBool::new(true),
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
            boot_authority: Arc::default(),
            authority_anchor: Mutex::new(None),
            authority_dr_deps: Mutex::new(None),
            authority_trusted_keys: Mutex::new(BTreeMap::new()),
        })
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
        aifina_core::ensure_product_catalog_registered();
        let ws_hub = Arc::new(WsIntentHub::new(
            config.ws_ring_capacity,
            shutdown_token.clone(),
        ));
        let authz = AuthzRuntime::default();
        let clock_override = Arc::new(AtomicI64::new(-1));
        let clock_fn = make_clock_fn(Arc::clone(&clock_override));
        let authority_enforcement_enabled = Arc::new(AtomicBool::new(false));
        let boot_authority: Arc<Mutex<BootAuthority>> = Arc::default();
        let enforced_flag = Arc::clone(&authority_enforcement_enabled);
        let authority = Arc::clone(&boot_authority);
        placement_router.set_boot_verified_predicate(Arc::new(move |org, pod, epoch| {
            if !enforced_flag.load(Ordering::Acquire) {
                return true;
            }
            authority
                .lock()
                .is_ok_and(|g| g.is_verified(org, pod, epoch))
        }));
        let custody: Arc<dyn FileCustodyPort> = Arc::new(PgFileCustody::new(
            Arc::clone(&placement_router),
            Arc::clone(&admission_control),
        ));
        let sdk_runtime = Arc::new(
            crate::sdk_host::ApiSdkRuntime::build_with_options(
                authz.clone(),
                Arc::clone(&clock_fn),
                Arc::clone(&ws_hub),
                Arc::clone(&custody),
                Arc::clone(&pii_vault),
                aifina_sdk::AifinaRuntimeConfig::default(),
                &config.sdk_composition,
                SdkDomainStoreMode::PgRouted {
                    router: Arc::clone(&placement_router),
                    admission: Arc::clone(&admission_control),
                },
            )
            .unwrap_or_else(|e| {
                tracing::error!(code = %e.code, detail = %e.detail, "sdk_runtime init failed");
                std::process::abort()
            }),
        );
        let router_opt = Some(Arc::clone(&placement_router));
        let authz_bus: Arc<dyn CommandBus> = Arc::new(AuthzCommandBus::new(
            command_bus,
            authz.clone(),
            router_opt.clone(),
            Arc::clone(&clock_fn),
        ));
        let cp_p = placement_router.cp_pool().cloned();
        let g = crate::middleware::placement_guard::PlacementGuardCommandBus::new(
            authz_bus,
            router_opt.clone(),
            cp_p.clone(),
        );
        let wrapped_bus: Arc<dyn CommandBus> =
            Arc::new(PiiLedgerSanitizerMiddleware::new(Arc::new(g)));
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
        let auth_epochs = Arc::new(super::bff_auth::DistributedAuthEpochCache::with_cp_pool(
            cp_p.clone(),
        ));
        Self {
            edo: None,
            signing_devices: None,
            ukep: None,
            assistant: None,
            finbridge: Vec::new(),
            bank: None,
            draft_handoffs: Default::default(),
            bank_workers: Default::default(),
            bank_shutdown: shutdown_token,
            edo_registry: Arc::new(erp_sdk_edo::EdoOperatorRegistry::with_builtins()),
            bank_registry: Arc::new(erp_sdk_banking::BankProviderRegistry::new()),
            submission_registry: Arc::new(erp_sdk_submission::SubmissionGatewayRegistry::new()),
            signing_port: None,
            mandate_verifier: None,
            signature_upgrade: None,
            config,
            ready: AtomicBool::new(true),
            active_tx_count: AtomicU64::new(0),
            kill_switch: ArcSwap::from_pointee(KillSwitchSnapshot::default()),
            reghub_killswitch: ArcSwap::from_pointee(
                aifina_reghub::FourBarrierKillSwitchCoordinator::new(HashMap::new()),
            ),
            reghub_capabilities: Some(crate::routes::reghub::CapabilityTokenStore::postgres(
                placement_router.clone(),
            )),
            authz,
            pii_vault,
            idempotency: IdempotencyCoordinator::new(),
            action_attempts: Default::default(),
            org_archive: Default::default(),
            ukep_prepare_disabled: AtomicBool::new(
                std::env::var("AIFINA_UKEP_PREPARE_DISABLED").as_deref() == Ok("1"),
            ),
            edo_send_disabled: AtomicBool::new(false),
            edo_last_exchange: Mutex::new(std::collections::BTreeMap::new()),
            ws_hub,
            sdk_runtime,
            jti_replay_store: JtiReplayStore::default(),
            sibling: Default::default(),
            sibling_verifying_keys: HashMap::new(),
            wire_verifying_keys: HashMap::new(),
            wire_key_bindings: HashMap::new(),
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
            oidc_jwks: Arc::new(crate::oidc_jwks::Ed25519JwksVerifier::default()),
            bff_sessions: Arc::new(super::bff_auth::BffSessionStore(cp_p)),
            auth_epochs,
            active_session_personas: Mutex::new(HashMap::new()),
            #[cfg(test)]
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
            month_close_write_enabled: AtomicBool::new(true),
            regcontent_apply_enabled: AtomicBool::new(true),
            return_create_enabled: AtomicBool::new(true),
            return_submit_enabled: AtomicBool::new(true),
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
            boot_authority,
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

    /// Installs composition-root transport registries onto [`ApiState`].
    #[must_use]
    pub fn with_registries(
        mut self,
        edo_registry: Arc<erp_sdk_edo::EdoOperatorRegistry>,
        bank_registry: Arc<erp_sdk_banking::BankProviderRegistry>,
        submission_registry: Arc<erp_sdk_submission::SubmissionGatewayRegistry>,
    ) -> Self {
        self.edo_registry = edo_registry;
        self.bank_registry = bank_registry;
        self.submission_registry = submission_registry;
        self
    }

    /// Installs composition-root cryptographic signing and mandate ports onto [`ApiState`].
    #[must_use]
    pub fn with_signing_ports(
        mut self,
        signing_port: Option<Arc<dyn aifina_ports::DocumentSigningPort>>,
        mandate_verifier: Option<Arc<dyn aifina_ports::MandateVerifierPort>>,
        signature_upgrade: Option<Arc<dyn aifina_ports::SignatureUpgradePort>>,
    ) -> Self {
        self.signing_port = signing_port.clone();
        self.mandate_verifier = mandate_verifier.clone();
        self.signature_upgrade = signature_upgrade;
        let _ = self
            .sdk_runtime
            .register_signing_ports(signing_port, mandate_verifier);
        self
    }

    /// Registers host-provisioned FinBridge subscriptions before boot admission.
    #[must_use]
    pub fn with_finbridge(
        mut self,
        subscriptions: Vec<Arc<crate::workers::finbridge::Subscription>>,
    ) -> Self {
        self.finbridge = subscriptions;
        self
    }
}
use aifina_ports::CommandBus;
