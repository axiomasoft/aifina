//! Embedded [`aifina_sdk::AifinaHost`] runtime powering dogfooded modules, dynamic
//! command/query/event dispatch, UI extension projection, and DI overrides in `aifina-api`.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock, atomic::AtomicBool};

mod storage;
use storage::DomainBundles;
pub use storage::{ActiveInboxPort, ActiveOutboxPort};

use aifina_authz::ABILITY_CATALOG;
use aifina_bridges::sdk_adapters::{FinBridgeBillingAdapter, SiblingFederationAdapter};
use aifina_core::{
    AccessRequirement, EventEnvelope, OutcomeState, ProblemDetails, TenantCtx, TrustTier,
};
use aifina_licensing::AxlicQuotaMeteringAdapter;
use aifina_ports::integrations::{
    BillingPort, FederationBridgePort, NotificationChannel, NotificationDeliveryReceipt,
    NotificationPort, NotificationRequest, QuotaMeteringPort,
};
use aifina_ports::{BoxFuture, FileCustodyPort};
use aifina_sdk::erp_sdk_ports::{ErpModule, EventSubscriber};
use aifina_sdk::{
    AifinaEntitlementSlot, AifinaHost, AifinaModuleBuilder, AifinaNavGroup, AifinaRuntimeConfig,
    BuiltAifinaModule,
};
use erp_sdk_authz::{CapabilitySet, PolicySnapshotProvider, ScopePolicySnapshot};
use erp_sdk_runtime::{InMemoryIdempotencyStore, block_on_sync};

use crate::authz_runtime::AuthzRuntime;
use crate::ws::WsIntentHub;

/// Fail-closed policy snapshot resolver bridging `AuthzRuntime` with dynamic module grants.
pub struct AifinaPolicySnapshotResolver {
    authz: AuthzRuntime,
    clock_fn: Arc<dyn Fn() -> i64 + Send + Sync>,
    policy_epochs: RwLock<BTreeMap<String, u64>>,
    staff_epochs: RwLock<BTreeMap<String, u64>>,
    module_abilities: RwLock<BTreeMap<(String, String), BTreeSet<String>>>,
    org_entitlements: RwLock<BTreeMap<String, BTreeSet<String>>>,
    enabled_flags: RwLock<BTreeSet<String>>,
    contour: String,
}

impl AifinaPolicySnapshotResolver {
    /// Creates a resolver anchored to `authz` and `clock_fn`.
    #[must_use]
    pub fn new(authz: AuthzRuntime, clock_fn: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self {
            authz,
            clock_fn,
            policy_epochs: RwLock::new(BTreeMap::new()),
            staff_epochs: RwLock::new(BTreeMap::new()),
            module_abilities: RwLock::new(BTreeMap::new()),
            org_entitlements: RwLock::new(BTreeMap::new()),
            enabled_flags: RwLock::new(BTreeSet::new()),
            contour: "cloud".to_owned(),
        }
    }

    /// Sets the authoritative `policy_epoch` for `org_id`.
    pub fn set_policy_epoch(&self, org_id: impl Into<String>, epoch: u64) {
        if let Ok(mut map) = self.policy_epochs.write() {
            map.insert(org_id.into(), epoch);
        }
    }

    /// Sets the authoritative `staff_epoch` for `actor_id`.
    pub fn set_staff_epoch(&self, actor_id: impl Into<String>, epoch: u64) {
        if let Ok(mut map) = self.staff_epochs.write() {
            map.insert(actor_id.into(), epoch);
        }
    }

    /// Grants a dynamically registered module ability to `(org_id, actor_id)`.
    pub fn grant_module_ability(
        &self,
        org_id: impl Into<String>,
        actor_id: impl Into<String>,
        ability: impl Into<String>,
    ) {
        if let Ok(mut map) = self.module_abilities.write() {
            map.entry((org_id.into(), actor_id.into()))
                .or_default()
                .insert(ability.into());
        }
    }

    /// Grants a commercial entitlement slot to `org_id`.
    pub fn grant_entitlement_slot(&self, org_id: impl Into<String>, slot: impl Into<String>) {
        if let Ok(mut map) = self.org_entitlements.write() {
            map.entry(org_id.into()).or_default().insert(slot.into());
        }
    }

    /// Enables a runtime feature flag for access-guard evaluation.
    pub fn enable_feature_flag(&self, flag: impl Into<String>) {
        if let Ok(mut set) = self.enabled_flags.write() {
            set.insert(flag.into());
        }
    }
}

impl PolicySnapshotProvider for AifinaPolicySnapshotResolver {
    fn resolve_snapshot<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<ScopePolicySnapshot, ProblemDetails>> {
        Box::pin(async move {
            let now = (self.clock_fn)();
            let mut caps = CapabilitySet::empty();
            if let Ok(snap) = self.authz.compile_snapshot_for_ctx(ctx, now) {
                for spec in ABILITY_CATALOG {
                    if snap.effective_mask.contains_bit(spec.bit_index) {
                        caps.insert(spec.key);
                    }
                }
            }
            if let Ok(map) = self.module_abilities.read()
                && let Some(extra) = map.get(&(
                    ctx.org_id.as_str().to_owned(),
                    ctx.actor_id.as_str().to_owned(),
                ))
            {
                for ability in extra {
                    caps.insert(ability.clone());
                }
            }

            let expected_policy_epoch = self
                .policy_epochs
                .read()
                .ok()
                .and_then(|m| m.get(ctx.org_id.as_str()).copied())
                .unwrap_or(ctx.policy_epoch);
            let expected_staff_epoch = self
                .staff_epochs
                .read()
                .ok()
                .and_then(|m| m.get(ctx.actor_id.as_str()).copied())
                .unwrap_or(ctx.staff_epoch);

            let mut active_entitlement_slots =
                BTreeSet::from([AifinaEntitlementSlot::AppCore.as_str().to_owned()]);
            if let Ok(map) = self.org_entitlements.read()
                && let Some(slots) = map.get(ctx.org_id.as_str())
            {
                active_entitlement_slots.extend(slots.iter().cloned());
            }
            let enabled_feature_flags = self
                .enabled_flags
                .read()
                .map(|s| s.clone())
                .unwrap_or_default();

            Ok(ScopePolicySnapshot {
                tenant_id: ctx.tenant_id.clone(),
                org_id: ctx.org_id.clone(),
                expected_policy_epoch,
                expected_staff_epoch,
                granted_abilities: caps,
                active_entitlement_slots,
                enabled_feature_flags,
                allowed_operational_units: BTreeSet::new(),
                active_contour: Some(self.contour.clone()),
                human_proof_verified: false,
            })
        })
    }
}

/// Event subscriber forwarding every `EventBus` envelope into org-scoped [`WsIntentHub`].
pub struct WsIntentEventSubscriber {
    ws_hub: Arc<WsIntentHub>,
    patterns: Vec<String>,
}

impl WsIntentEventSubscriber {
    /// Creates a new subscriber bridging events into `ws_hub`.
    #[must_use]
    pub fn new(ws_hub: Arc<WsIntentHub>) -> Self {
        Self {
            ws_hub,
            patterns: vec!["*".to_owned()],
        }
    }
}

impl EventSubscriber for WsIntentEventSubscriber {
    fn subscriber_id(&self) -> &str {
        "aifina.core.ws_intent_bridge"
    }

    fn topic_patterns(&self) -> &[String] {
        &self.patterns
    }

    fn on_event<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        event: &'a EventEnvelope,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let channel = format!("org.{}.events", event.meta.org_id);
            let _ = self.ws_hub.publish_event(
                &event.meta.org_id,
                channel,
                event.meta.event_type.clone(),
                event.payload.clone(),
            );
            Ok(())
        })
    }
}

/// Notification adapter forwarding `InApp` notifications into [`WsIntentHub`].
pub struct WsIntentNotificationAdapter {
    ws_hub: Arc<WsIntentHub>,
}

impl NotificationPort for WsIntentNotificationAdapter {
    fn send<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: NotificationRequest,
    ) -> BoxFuture<'a, Result<NotificationDeliveryReceipt, ProblemDetails>> {
        Box::pin(async move {
            let channel = format!("org.{}.notifications", ctx.org_id);
            let ev = self.ws_hub.publish_event(
                &ctx.org_id,
                channel,
                request.template_key,
                serde_json::json!({
                    "title": request.title,
                    "body": request.body,
                    "channel": request.channel,
                }),
            );
            Ok(NotificationDeliveryReceipt {
                delivery_id: ev.event_id,
                channel: NotificationChannel::InApp,
                outcome: OutcomeState::Confirmed,
            })
        })
    }
}

/// Builds the built-in first-party `aifina.core.shell` module registered on startup.
pub fn core_shell_module() -> Result<BuiltAifinaModule, ProblemDetails> {
    AifinaModuleBuilder::new("aifina.core.shell", "0.1.0")
        .name("AiFina Core Shell")
        .description("Built-in platform shell navigation and extension host foundation")
        .trust_tier(TrustTier::FirstParty)
        .capability("core.shell")
        .nav_item(
            "core.dashboard",
            AifinaNavGroup::Operations,
            "Dashboard",
            "/dashboard",
            Some("home"),
            1,
            AccessRequirement::authenticated(),
        )
        .route(
            "core.dashboard.route",
            "/dashboard",
            "studio.owner_cockpit",
            "Dashboard",
            AccessRequirement::authenticated(),
        )
        .build()
}

/// Declarative module composition, disabling, override, and priority options for `aifina-sdk`.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SdkCompositionOptions {
    /// Base module IDs (or short suffixes such as `"enterprise"`, `"trade"`) to skip at boot.
    pub disabled_base_modules: BTreeSet<String>,
    /// Explicit DI service overrides (`service_key -> impl_name`), validated fail-closed.
    pub service_overrides: BTreeMap<String, String>,
    /// Deterministic module load/patch order (`module_id -> priority`; lower loads first).
    pub module_priority: BTreeMap<String, i32>,
    /// Development-only dynamic plugin loading, disabled by default.
    #[serde(default)]
    pub dev_wasm_plugins: crate::wasm_policy::DevWasmPluginPolicy,
}

impl SdkCompositionOptions {
    /// Returns `true` when `module_id` (or its `aifina.config.<short>` suffix) is disabled.
    #[must_use]
    pub fn is_module_disabled(&self, module_id: &str) -> bool {
        if self.disabled_base_modules.contains(module_id) {
            return true;
        }
        if let Some(short) = module_id.strip_prefix("aifina.config.")
            && self.disabled_base_modules.contains(short)
        {
            return true;
        }
        false
    }

    /// Resolves configured load priority for `module_id` (exact match, short alias, or `0`).
    #[must_use]
    pub fn priority_for(&self, module_id: &str) -> i32 {
        if let Some(p) = self.module_priority.get(module_id) {
            return *p;
        }
        if let Some(short) = module_id.strip_prefix("aifina.config.")
            && let Some(p) = self.module_priority.get(short)
        {
            return *p;
        }
        0
    }
}

/// Explicit persistent storage binding for the embedded [`AifinaHost`].
#[derive(Clone)]
pub enum SdkDomainStoreMode {
    /// PostgreSQL 19 with per-organization routing and shared-pod admission.
    PgRouted {
        /// Resolves each tenant's current pod.
        router: Arc<aifina_store_pg::PlacementRouter>,
        /// Shares the HTTP request's admission budget.
        admission: Arc<aifina_store_pg::PerOrgTokenBucket>,
    },
    /// Persistent encrypted SQLite 3.54 STRICT database for a local installation.
    SqlitePersistent(aifina_store_sqlite::sdk_adapters::SqliteSdkAdapterBundle),
    /// No domain storage. SDK mutations fail closed.
    Unconfigured,
    /// Temporary encrypted SQLite database for tests only.
    #[cfg(any(test, feature = "test-support"))]
    TempSqlite,
}

impl SdkDomainStoreMode {
    pub(crate) fn standalone() -> Self {
        #[cfg(any(test, feature = "test-support"))]
        {
            Self::TempSqlite
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            Self::Unconfigured
        }
    }
}

/// Runtime container bundling the embedded [`AifinaHost`], policy resolver, outbox mirror,
/// inbox deduplicator, and per-webhook HMAC secrets.
pub struct ApiSdkRuntime {
    /// Embedded modular SDK host.
    pub host: Arc<AifinaHost>,
    /// Live fail-closed policy snapshot resolver.
    pub policy_resolver: Arc<AifinaPolicySnapshotResolver>,
    /// Transactional outbox mirror recording all `Integration` events published via `EventBus`.
    pub outbox: Arc<ActiveOutboxPort>,
    /// Inbox deduplicator used for inbound webhook idempotency.
    pub inbox: Arc<ActiveInboxPort>,
    domain: Arc<RwLock<Arc<DomainBundles>>>,
    sdk_schema_verified: AtomicBool,
    relay_coverage_required: AtomicBool,
    relay_coverage_ready: AtomicBool,
    /// Per-`(module_id, hook_key)` HMAC-SHA256 webhook signing secrets.
    webhook_secrets: RwLock<BTreeMap<(String, String), Vec<u8>>>,
    /// Host-registered object/field-level permission specs supplementing `bundle.permissions`.
    object_permissions:
        RwLock<BTreeMap<String, aifina_sdk::aifina_sdk_metadata::ObjectPermissionSpec>>,
    /// Host Ed25519 signing key authenticating `GET /api/v1/sdk/ui/catalogue`.
    ui_signing_key: ed25519_dalek::SigningKey,
    /// Authoritative module epoch states (`ACTIVE`, `PARKED`, `SECURITY_REVOKED`).
    module_epochs: RwLock<BTreeMap<String, aifina_core::ModuleEpochRecord>>,
    /// Hard (non-optional) dependencies declared by mounted modules.
    registered_dependencies: RwLock<BTreeMap<String, Vec<String>>>,
    dev_wasm_policy: crate::wasm_policy::DevWasmPluginPolicy,
    /// Shared lazily initialized hardened Wasmtime host runtime for dynamic SDK plugins.
    wasm_runtime: RwLock<Option<Arc<aifina_wasm_host::WasmHostRuntime>>>,
    /// Hot-loaded dynamic `aifina:sdk/plugin@1.0.0` WASM instances keyed by `module_id`.
    wasm_plugins: RwLock<BTreeMap<String, Arc<aifina_wasm_host::WasmPluginInstance>>>,
}

impl ApiSdkRuntime {
    /// Builds, wires default bridge/platform/ecosystem DI ports, registers core + enterprise
    /// modules (with default composition options), and boots the embedded [`AifinaHost`] to `Ready`.
    pub fn build_default(
        authz: AuthzRuntime,
        clock_fn: Arc<dyn Fn() -> i64 + Send + Sync>,
        ws_hub: Arc<WsIntentHub>,
        custody: Arc<dyn FileCustodyPort>,
        pii_vault: Arc<crate::pii_vault_runtime::PiiVaultRuntime>,
        config: AifinaRuntimeConfig,
    ) -> Result<Self, ProblemDetails> {
        Self::build_with_options(
            authz,
            clock_fn,
            ws_hub,
            custody,
            pii_vault,
            config,
            &SdkCompositionOptions::default(),
            SdkDomainStoreMode::standalone(),
        )
    }

    /// Builds the embedded [`AifinaHost`] honoring [`SdkCompositionOptions`] (disabled base modules).
    #[expect(
        clippy::too_many_arguments,
        reason = "explicit SDK storage at the composition root"
    )]
    pub fn build_with_options(
        authz: AuthzRuntime,
        clock_fn: Arc<dyn Fn() -> i64 + Send + Sync>,
        ws_hub: Arc<WsIntentHub>,
        custody: Arc<dyn FileCustodyPort>,
        pii_vault: Arc<crate::pii_vault_runtime::PiiVaultRuntime>,
        config: AifinaRuntimeConfig,
        options: &SdkCompositionOptions,
        store_mode: SdkDomainStoreMode,
    ) -> Result<Self, ProblemDetails> {
        let clock_ms = {
            let clock = Arc::clone(&clock_fn);
            Arc::new(move || clock().saturating_mul(1_000))
        };
        let policy_resolver = Arc::new(AifinaPolicySnapshotResolver::new(authz, clock_fn));
        let domain = Arc::new(RwLock::new(Arc::new(DomainBundles::default())));
        let outbox = Arc::new(ActiveOutboxPort(Arc::clone(&domain)));
        let inbox = Arc::new(ActiveInboxPort(Arc::clone(&domain)));
        let core_mod = Arc::new(core_shell_module()?);
        let mut initial_deps = BTreeMap::new();

        let mut builder = AifinaHost::builder()
            .with_clock(clock_ms)
            .with_runtime_config(config)
            .with_policy_resolver(Arc::clone(&policy_resolver) as Arc<dyn PolicySnapshotProvider>)
            .with_idempotency_store(Arc::new(InMemoryIdempotencyStore::default()))
            .with_outbox(Arc::clone(&outbox) as _)
            .with_inbox(Arc::clone(&inbox) as _)
            .with_aifina_module(core_mod);

        if !options.is_module_disabled("aifina.config.enterprise") {
            let enterprise_mod =
                Arc::new(aifina_config_enterprise::sdk_module::enterprise_module()?);
            let m = ErpModule::manifest(&*enterprise_mod);
            initial_deps.insert(
                m.id.as_str().to_owned(),
                m.dependencies
                    .iter()
                    .filter(|d| !d.optional)
                    .map(|d| d.module_id.as_str().to_owned())
                    .collect(),
            );
            builder = builder.with_aifina_module(enterprise_mod);
        }

        let host = builder.build()?;

        register_enterprise_pg_metadata_hook();

        let di = host.services();
        let bundles = DomainBundles::register(&di, store_mode)?;
        let verified = bundles.persistent_sqlite();
        *domain
            .write()
            .map_err(|_| storage::uninitialized("SDK storage lock unavailable"))? =
            Arc::new(bundles);
        crate::sdk_ecosystem_adapters::register_default_ecosystem_ports(
            &di,
            pii_vault,
            Arc::clone(&custody),
            Arc::clone(&ws_hub),
            host.event_bus(),
        )?;
        di.register_default::<dyn BillingPort>(
            "billing.port",
            Arc::new(FinBridgeBillingAdapter::new()),
        )?;
        di.register_default::<dyn QuotaMeteringPort>(
            "quota.port",
            Arc::new(AxlicQuotaMeteringAdapter::new()),
        )?;
        di.register_default::<dyn FederationBridgePort>(
            "federation.bridge.port",
            Arc::new(SiblingFederationAdapter::new()),
        )?;
        di.register_default::<dyn NotificationPort>(
            "notification.port",
            Arc::new(WsIntentNotificationAdapter {
                ws_hub: Arc::clone(&ws_hub),
            }),
        )?;
        di.register_default::<dyn FileCustodyPort>("storage.port", custody)?;
        // Built-in replaceable inventory costing & treasury budget limit strategies.
        {
            use aifina_sdk::aifina_sdk_inventory::{
                CostingStrategy, FifoCostingStrategy, LifoCostingStrategy,
                WeightedAverageCostingStrategy,
            };
            use aifina_sdk::aifina_sdk_treasury::{BudgetLimitPolicy, DefaultBudgetLimitPolicy};
            use erp_sdk_runtime::OverrideSource;
            di.register_named::<dyn CostingStrategy>(
                "inventory.costing_strategy",
                "default",
                OverrideSource::Default,
                Arc::new(FifoCostingStrategy),
            )?;
            di.register_named::<dyn CostingStrategy>(
                "inventory.costing_strategy",
                "fifo",
                OverrideSource::Default,
                Arc::new(FifoCostingStrategy),
            )?;
            di.register_named::<dyn CostingStrategy>(
                "inventory.costing_strategy",
                "lifo",
                OverrideSource::Default,
                Arc::new(LifoCostingStrategy),
            )?;
            di.register_named::<dyn CostingStrategy>(
                "inventory.costing_strategy",
                "weighted_average",
                OverrideSource::Default,
                Arc::new(WeightedAverageCostingStrategy),
            )?;
            di.register_named::<dyn BudgetLimitPolicy>(
                "treasury.budget_limit_policy",
                "default",
                OverrideSource::Default,
                Arc::new(DefaultBudgetLimitPolicy),
            )?;
        }

        host.event_bus()
            .register_subscriber(None, Arc::new(WsIntentEventSubscriber::new(ws_hub)))?;

        block_on_sync(host.boot_all())?;
        block_on_sync(host.ready_all())?;

        let mut ui_seed = [0u8; 32];
        if let Err(err) = getrandom::fill(&mut ui_seed) {
            return Err(ProblemDetails::from_code(
                "aifina.crypto.csprng_failed",
                format!("failed to generate UI catalogue signing key: {err}"),
            )
            .with_status(500));
        }
        let ui_signing_key = ed25519_dalek::SigningKey::from_bytes(&ui_seed);

        Ok(Self {
            host: Arc::new(host),
            policy_resolver,
            outbox,
            inbox,
            sdk_schema_verified: AtomicBool::new(verified),
            relay_coverage_required: AtomicBool::new(false),
            relay_coverage_ready: AtomicBool::new(false),
            domain,
            webhook_secrets: RwLock::new(BTreeMap::new()),
            object_permissions: RwLock::new(BTreeMap::new()),
            ui_signing_key,
            module_epochs: RwLock::new(BTreeMap::new()),
            registered_dependencies: RwLock::new(initial_deps),
            dev_wasm_policy: options.dev_wasm_plugins.clone(),
            wasm_runtime: RwLock::new(None),
            wasm_plugins: RwLock::new(BTreeMap::new()),
        })
    }

    /// Registers or replaces an [`ObjectPermissionSpec`](aifina_sdk::aifina_sdk_metadata::ObjectPermissionSpec)
    /// (including FLS field rules) enforced on `/api/v1/sdk/*` endpoints.
    pub fn set_object_permission(
        &self,
        spec: aifina_sdk::aifina_sdk_metadata::ObjectPermissionSpec,
    ) {
        if let Ok(mut guard) = self.object_permissions.write() {
            guard.insert(spec.object_key.clone(), spec);
        }
    }

    /// Looks up the effective object permission spec for `object_key`.
    #[must_use]
    pub fn object_permission(
        &self,
        object_key: &str,
    ) -> Option<aifina_sdk::aifina_sdk_metadata::ObjectPermissionSpec> {
        self.object_permissions
            .read()
            .ok()
            .and_then(|g| g.get(object_key).cloned())
            .or_else(|| {
                self.host
                    .metadata_snapshot()
                    .bundle
                    .permissions
                    .into_iter()
                    .find(|p| p.object_key == object_key)
            })
    }

    /// Promotes the merged (post-`ExtensionPatch`) `MetadataBundle` onto the active Dual-DB
    /// store (`PG19` if attached, otherwise `SQLite 3.54 STRICT`).
    pub async fn promote_metadata(
        &self,
        enable_migrations: bool,
    ) -> Result<aifina_store_sqlite::sdk_adapters::PromoteMetadataReceipt, ProblemDetails> {
        let bundle = self.host.metadata_snapshot().bundle;
        if let Some(pg) = self.pg_domain_bundle() {
            return aifina_store_pg::sdk_adapters::metadata_ddl::promote_metadata_bundle(
                pg.backend.require_single_pool()?,
                &bundle,
                enable_migrations,
            )
            .await;
        }
        let sq = self.sqlite_domain_bundle().ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.storage.uninitialized",
                "no active Dual-DB SDK adapter bundle attached",
            )
            .with_status(503)
        })?;
        aifina_store_sqlite::sdk_adapters::metadata_ddl::promote_metadata_bundle(
            &sq.host,
            &bundle,
            enable_migrations,
        )
        .await
    }

    /// Same as [`Self::promote_metadata`] using an explicit PG admin pool (for RLS migrations).
    pub async fn promote_metadata_pg_admin(
        &self,
        admin_pool: &sqlx::PgPool,
        enable_migrations: bool,
    ) -> Result<aifina_store_sqlite::sdk_adapters::PromoteMetadataReceipt, ProblemDetails> {
        let bundle = self.host.metadata_snapshot().bundle;
        aifina_store_pg::sdk_adapters::metadata_ddl::promote_metadata_bundle(
            admin_pool,
            &bundle,
            enable_migrations,
        )
        .await
    }

    /// Registers optional host signing and mandate verification ports into DI.
    pub fn register_signing_ports(
        &self,
        signing_port: Option<Arc<dyn aifina_ports::DocumentSigningPort>>,
        mandate_verifier: Option<Arc<dyn aifina_ports::MandateVerifierPort>>,
    ) -> Result<(), ProblemDetails> {
        let di = self.host.services();
        if let Some(port) = signing_port {
            di.register_default::<dyn aifina_ports::DocumentSigningPort>(
                "signing.document.port",
                port,
            )?;
        }
        if let Some(verifier) = mandate_verifier {
            di.register_default::<dyn aifina_ports::MandateVerifierPort>(
                "signing.mandate_verifier.port",
                verifier,
            )?;
        }
        Ok(())
    }

    /// Configures the HMAC-SHA256 signing secret for `(module_id, hook_key)`.
    pub fn set_webhook_secret(
        &self,
        module_id: impl Into<String>,
        hook_key: impl Into<String>,
        secret: Vec<u8>,
    ) {
        if let Ok(mut map) = self.webhook_secrets.write() {
            map.insert((module_id.into(), hook_key.into()), secret);
        }
    }

    /// Reads the configured HMAC-SHA256 signing secret for `(module_id, hook_key)`.
    #[must_use]
    pub fn webhook_secret(&self, module_id: &str, hook_key: &str) -> Option<Vec<u8>> {
        self.webhook_secrets
            .read()
            .ok()
            .and_then(|m| m.get(&(module_id.to_owned(), hook_key.to_owned())).cloned())
    }

    /// Dynamically registers, boots, and readies an additional module on the running host.
    pub fn register_and_boot_module(
        &self,
        module: Arc<dyn ErpModule>,
    ) -> Result<(), ProblemDetails> {
        let m = module.manifest();
        let mod_id = m.id.as_str().to_owned();
        let hard_deps: Vec<String> = m
            .dependencies
            .iter()
            .filter(|d| !d.optional)
            .map(|d| d.module_id.as_str().to_owned())
            .collect();
        self.host.register_module(module)?;
        if let Ok(mut guard) = self.registered_dependencies.write() {
            guard.insert(mod_id, hard_deps);
        }
        block_on_sync(self.host.boot_all())?;
        block_on_sync(self.host.ready_all())?;
        Ok(())
    }

    /// Returns the base64-encoded raw 32-byte Ed25519 public key verifying UI catalogue entries.
    #[must_use]
    pub fn ui_catalogue_public_key_b64(&self) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .encode(self.ui_signing_key.verifying_key().to_bytes())
    }

    /// Signs a UI contribution JSON object using RFC 8785 JCS + Ed25519, returning base64 signature.
    pub fn sign_ui_contribution(
        &self,
        entry: &serde_json::Value,
    ) -> Result<String, ProblemDetails> {
        use base64::Engine;
        use ed25519_dalek::Signer;
        let canonical = aifina_core::canonicalize_jcs_string(entry).map_err(|e| {
            ProblemDetails::from_code("aifina.ui.invalid_contribution", e.to_string())
                .with_status(500)
        })?;
        let sig = self.ui_signing_key.sign(canonical.as_bytes());
        Ok(base64::engine::general_purpose::STANDARD.encode(sig.to_bytes()))
    }

    /// Updates authoritative module epoch state and broadcasts `sdk.module_epoch.changed` via WS.
    pub fn apply_module_epoch(
        &self,
        org_id: &aifina_core::OrgId,
        record: aifina_core::ModuleEpochRecord,
        ws_hub: &WsIntentHub,
    ) {
        let state_str = match record.status {
            aifina_core::ModuleEpochStatus::Active => "ACTIVE",
            aifina_core::ModuleEpochStatus::Parked => "PARKED",
            aifina_core::ModuleEpochStatus::SecurityRevoked => "SECURITY_REVOKED",
        };
        if let Ok(mut guard) = self.module_epochs.write() {
            if let Some(prev) = guard.get(record.module_id.as_str())
                && prev.status == aifina_core::ModuleEpochStatus::SecurityRevoked
            {
                return;
            }
            guard.insert(record.module_id.as_str().to_owned(), record.clone());
        }
        if record.status != aifina_core::ModuleEpochStatus::Active
            && let Ok(plugins) = self.wasm_plugins.read()
            && let Some(plugin) = plugins.get(record.module_id.as_str())
        {
            plugin.revoke();
        }
        let _ = ws_hub.publish_event(
            org_id,
            format!("org.{org_id}.events"),
            "sdk.module_epoch.changed".to_owned(),
            serde_json::json!({
                "moduleId": record.module_id.as_str(),
                "generation": record.generation,
                "state": state_str,
            }),
        );
    }

    /// Returns authoritative module epoch records for all registered and tracked modules.
    #[must_use]
    pub fn module_epochs_snapshot(&self) -> Vec<aifina_core::ModuleEpochRecord> {
        let mut map: BTreeMap<String, aifina_core::ModuleEpochRecord> = BTreeMap::new();
        for entry in self.host.health_report() {
            let id_str = entry.id.as_str().to_owned();
            map.insert(
                id_str,
                aifina_core::ModuleEpochRecord {
                    module_id: entry.id,
                    generation: 1,
                    status: aifina_core::ModuleEpochStatus::Active,
                },
            );
        }
        if let Ok(guard) = self.module_epochs.read() {
            for (k, v) in guard.iter() {
                map.insert(k.clone(), v.clone());
            }
        }
        map.into_values().collect()
    }

    /// Returns `true` unless `module_id` is explicitly `PARKED` or `SECURITY_REVOKED`.
    #[must_use]
    pub fn is_module_active(&self, module_id: &str) -> bool {
        self.module_epochs
            .read()
            .ok()
            .and_then(|g| g.get(module_id).map(|r| r.status))
            .is_none_or(|st| st == aifina_core::ModuleEpochStatus::Active)
    }

    /// Dynamically registers, boots, and readies a typed [`BuiltAifinaModule`].
    pub fn register_and_boot_aifina_module(
        &self,
        module: Arc<BuiltAifinaModule>,
    ) -> Result<(), ProblemDetails> {
        let m = ErpModule::manifest(&*module);
        let mod_id = m.id.as_str().to_owned();
        let hard_deps: Vec<String> = m
            .dependencies
            .iter()
            .filter(|d| !d.optional)
            .map(|d| d.module_id.as_str().to_owned())
            .collect();
        self.host.register_aifina_module(module)?;
        if let Ok(mut guard) = self.registered_dependencies.write() {
            guard.insert(mod_id, hard_deps);
        }
        block_on_sync(self.host.boot_all())?;
        block_on_sync(self.host.ready_all())?;
        Ok(())
    }

    /// Validates disabled-module dependency conflicts and explicit DI overrides fail-closed,
    /// then applies all verified overrides to [`ServiceContainer`](erp_sdk_runtime::ServiceContainer).
    pub fn validate_and_apply_overrides(
        &self,
        options: &SdkCompositionOptions,
    ) -> Result<(), ProblemDetails> {
        if let Ok(deps_map) = self.registered_dependencies.read() {
            for (mod_id, hard_deps) in deps_map.iter() {
                for dep in hard_deps {
                    if options.is_module_disabled(dep) {
                        return Err(ProblemDetails::from_code(
                            "aifina.composition.disabled_dependency_conflict",
                            format!(
                                "mounted module `{mod_id}` requires disabled base module `{dep}`"
                            ),
                        )
                        .with_status(400));
                    }
                }
            }
        }
        let services = self.host.services();
        let diagnostics = services.diagnostics();
        for (service_key, impl_name) in &options.service_overrides {
            let valid = diagnostics
                .iter()
                .find(|info| info.service_key == *service_key)
                .is_some_and(|info| info.candidates.iter().any(|c| c == impl_name));
            if !valid {
                return Err(ProblemDetails::from_code(
                    "aifina.composition.unknown_service_override",
                    format!(
                        "override `{impl_name}` is not a registered candidate for service `{service_key}`"
                    ),
                )
                .with_status(400));
            }
        }
        for (service_key, impl_name) in &options.service_overrides {
            services.select_override(service_key.clone(), impl_name.clone())?;
        }
        Ok(())
    }

    /// Returns the development plugin limits fixed at startup.
    #[must_use]
    pub fn dev_wasm_policy(&self) -> &crate::wasm_policy::DevWasmPluginPolicy {
        &self.dev_wasm_policy
    }

    /// Hot-loads a dynamic `aifina:sdk/plugin@1.0.0` `.wasm` module into the running host
    /// without recompilation or server restart.
    pub fn load_wasm_plugin(
        &self,
        wasm_bytes: &[u8],
        whitelist: aifina_wasm_host::PluginCapabilityWhitelist,
        killswitch: Arc<arc_swap::ArcSwap<aifina_reghub::FourBarrierKillSwitchCoordinator>>,
        fuel_budget: Option<u64>,
    ) -> Result<crate::wasm_bridge::WasmPluginRegistration, ProblemDetails> {
        let (validated_whitelist, effective_fuel) = self
            .dev_wasm_policy
            .validate_runtime_load(&whitelist, fuel_budget)?;
        let rt = {
            let existing = self.wasm_runtime.read().ok().and_then(|g| g.clone());
            if let Some(r) = existing {
                r
            } else {
                let created = crate::wasm_bridge::init_wasm_runtime()?;
                if let Ok(mut guard) = self.wasm_runtime.write() {
                    *guard = Some(Arc::clone(&created));
                }
                created
            }
        };
        let (reg, instance, built) = crate::wasm_bridge::build_wasm_sdk_module(
            rt,
            wasm_bytes,
            validated_whitelist,
            killswitch,
            Some(effective_fuel),
        )?;
        let mut plugins = self.wasm_plugins.write().map_err(|_| {
            ProblemDetails::from_code("aifina.infra.lock_poisoned", "wasm plugin lock poisoned")
                .with_status(500)
        })?;
        let existing_modules: Vec<String> = self
            .host
            .health_report()
            .into_iter()
            .map(|h| h.id.as_str().to_owned())
            .collect();
        let existing_commands = self.host.command_bus().registered_commands();
        let existing_registers: Vec<String> = self
            .host
            .metadata_snapshot()
            .bundle
            .accumulation_registers
            .into_iter()
            .map(|r| r.key)
            .collect();
        crate::wasm_policy::prevalidate_wasm_registration(
            &reg.module_id,
            &reg.commands,
            &reg.registers,
            &existing_modules,
            &existing_commands,
            &existing_registers,
        )?;
        self.register_and_boot_aifina_module(built)?;
        plugins.insert(reg.module_id.clone(), instance);
        Ok(reg)
    }

    /// Looks up a hot-loaded WASM plugin instance by `module_id`.
    #[must_use]
    pub fn wasm_plugin(
        &self,
        module_id: &str,
    ) -> Option<Arc<aifina_wasm_host::WasmPluginInstance>> {
        self.wasm_plugins
            .read()
            .ok()
            .and_then(|g| g.get(module_id).cloned())
    }
}

struct EnterprisePgMetadataHook;

impl aifina_store_pg::adapters::metadata::PgMetadataExtensionHook for EnterprisePgMetadataHook {
    fn command_ability(&self, key: &str) -> Option<&'static str> {
        aifina_config_enterprise::command_ability(key)
    }

    fn dispatch<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        ctx: &'a TenantCtx,
        key: &'a str,
        value: &'a serde_json::Value,
        now: i64,
        _sandbox: bool,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let invoice = aifina_config_enterprise::invoice_source(key, value)?;
            if let Some(id) = &invoice
                && aifina_store_pg::adapters::metadata::query_metadata(
                    conn,
                    ctx,
                    false,
                    aifina_ledger::adapters::queries::MetadataQuery::Document(id.clone()),
                )
                .await?
                .data
                .is_null()
            {
                return Err(ProblemDetails::from_code(
                    "aifina.enterprise.not_found",
                    "Enterprise reference not found",
                )
                .with_status(404));
            }
            aifina_config_enterprise::dispatch(
                &mut aifina_store_pg::adapters::tax::transaction::Transaction(conn),
                ctx,
                key,
                value,
                now,
                true,
                invoice.as_ref(),
            )
            .await
        })
    }
}

fn register_enterprise_pg_metadata_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        aifina_store_pg::adapters::metadata::register_metadata_extension_hook(Arc::new(
            EnterprisePgMetadataHook,
        ));
    });
}
