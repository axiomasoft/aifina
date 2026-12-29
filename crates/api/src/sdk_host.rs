//! Embedded [`aifina_sdk::AifinaHost`] runtime powering dogfooded modules, dynamic
//! command/query/event dispatch, UI extension projection, ecosystem ports, and persistent SQLite
//! domain storage in `aifina-api`.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use aifina_authz::ABILITY_CATALOG;
use aifina_bridges::sdk_adapters::{FinBridgeBillingAdapter, SiblingFederationAdapter};
use aifina_core::{
    AccessRequirement, BusinessDate, EventEnvelope, OutcomeState, ProblemDetails, TenantCtx,
    TrustTier,
};
use aifina_licensing::AxlicQuotaMeteringAdapter;
use aifina_ports::integrations::{
    BillingPort, FederationBridgePort, NotificationChannel, NotificationDeliveryReceipt,
    NotificationPort, NotificationRequest, QuotaMeteringPort,
};
use aifina_ports::{BoxFuture, CustodyBlobRef, FileCustodyPort};
use aifina_sdk::erp_sdk_ports::{ErpModule, EventSubscriber};
use aifina_sdk::{
    AifinaEntitlementSlot, AifinaHost, AifinaModuleBuilder, AifinaNavGroup, AifinaRuntimeConfig,
    BuiltAifinaModule,
};
use aifina_sdk_domain::{PiiVaultPort, PiiVaultToken, RealtimeIntentPort, WormArchivePort, WormArchiveReceipt};
use aifina_store_sqlite::sdk_adapters::SqliteSdkStore;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use erp_sdk_authz::{CapabilitySet, PolicySnapshotProvider, ScopePolicySnapshot};
use erp_sdk_runtime::{
    InMemoryIdempotencyStore, InMemoryInboxPort, InMemoryOutboxPort, block_on_sync,
};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::authz_runtime::AuthzRuntime;
use crate::pii_vault_runtime::PiiVaultRuntime;
use crate::sdk_core_erp_module::{CoreErpHostHandle, core_erp_module};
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

/// Real-time WebSocket intent broadcaster backed by [`WsIntentHub`].
pub struct WsRealtimeIntentAdapter {
    ws_hub: Arc<WsIntentHub>,
}

impl RealtimeIntentPort for WsRealtimeIntentAdapter {
    fn emit_intent<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        channel: &'a str,
        event_type: &'a str,
        payload: serde_json::Value,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let _ = self.ws_hub.publish_event(
                &ctx.org_id,
                channel.to_owned(),
                event_type.to_owned(),
                payload,
            );
            Ok(())
        })
    }
}

/// Immutable WORM archive port backed by [`FileCustodyPort`].
pub struct CustodyWormArchiveAdapter {
    custody: Arc<dyn FileCustodyPort>,
}

impl WormArchivePort for CustodyWormArchiveAdapter {
    fn seal_package<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        package_key: &'a str,
        payload_bytes: Vec<u8>,
        retain_until: BusinessDate,
    ) -> BoxFuture<'a, Result<WormArchiveReceipt, ProblemDetails>> {
        Box::pin(async move {
            let put = self
                .custody
                .put_immutable_blob(&ctx.org_id, &payload_bytes, "application/octet-stream", package_key)
                .await?;
            Ok(WormArchiveReceipt {
                archive_id: put.blob_ref.0,
                sha256_hex: put.sha256_hex,
                retain_until,
                size_bytes: put.size_bytes,
            })
        })
    }

    fn verify_package<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        archive_id: &'a str,
        expected_sha256_hex: &'a str,
    ) -> BoxFuture<'a, Result<bool, ProblemDetails>> {
        Box::pin(async move {
            let verdict = self
                .custody
                .verify_custody_integrity(&ctx.org_id, &CustodyBlobRef(archive_id.to_owned()))
                .await?;
            Ok(verdict.intact && verdict.actual_sha256_hex == expected_sha256_hex)
        })
    }
}

struct SealedPiiEntry {
    org_id: String,
    subject_id: String,
    nonce: [u8; 12],
    ciphertext: Vec<u8>,
}

/// Host tenant-isolated AEAD PII Vault port anchored alongside [`PiiVaultRuntime`].
pub struct HostPiiVaultAdapter {
    _runtime: Arc<PiiVaultRuntime>,
    master_key: Zeroizing<[u8; 32]>,
    entries: RwLock<BTreeMap<String, SealedPiiEntry>>,
    seq: std::sync::atomic::AtomicU64,
}

impl HostPiiVaultAdapter {
    /// Creates a new adapter deriving per-org keys via SHA-256 domain separation.
    #[must_use]
    pub fn new(runtime: Arc<PiiVaultRuntime>) -> Self {
        let mut key = Zeroizing::new([0u8; 32]);
        let _ = getrandom::fill(key.as_mut());
        Self {
            _runtime: runtime,
            master_key: key,
            entries: RwLock::new(BTreeMap::new()),
            seq: std::sync::atomic::AtomicU64::new(1),
        }
    }

    fn derive_org_key(&self, org_id: &str) -> Zeroizing<[u8; 32]> {
        let mut hasher = Sha256::new();
        hasher.update(b"aifina.pii_vault.org_key.v1:");
        hasher.update(self.master_key.as_slice());
        hasher.update(org_id.as_bytes());
        let mut out = Zeroizing::new([0u8; 32]);
        out.copy_from_slice(&hasher.finalize());
        out
    }

    fn compute_blind_index(&self, org_id: &str, field_name: &str, value: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"aifina.pii_vault.blind_index.v1:");
        hasher.update(self.master_key.as_slice());
        hasher.update(org_id.as_bytes());
        hasher.update(b":");
        hasher.update(field_name.as_bytes());
        hasher.update(b":");
        hasher.update(value.trim().to_lowercase().as_bytes());
        hex::encode(hasher.finalize())
    }
}

impl PiiVaultPort for HostPiiVaultAdapter {
    fn seal_field<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        subject_id: &'a str,
        field_name: &'a str,
        plaintext: &'a str,
    ) -> BoxFuture<'a, Result<PiiVaultToken, ProblemDetails>> {
        Box::pin(async move {
            let org_key = self.derive_org_key(ctx.org_id.as_str());
            let cipher = ChaCha20Poly1305::new(org_key.as_slice().into());
            let mut nonce_bytes = [0u8; 12];
            getrandom::fill(&mut nonce_bytes).map_err(|e| {
                ProblemDetails::from_code("aifina.pii.rng_failed", e.to_string()).with_status(500)
            })?;
            let ciphertext = cipher
                .encrypt(Nonce::from_slice(&nonce_bytes), plaintext.as_bytes())
                .map_err(|_| {
                    ProblemDetails::from_code("aifina.pii.encrypt_failed", "AEAD encrypt failed")
                        .with_status(500)
                })?;
            let n = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let token_id = format!("pii_{n:08}");
            let blind_index_hex = self.compute_blind_index(ctx.org_id.as_str(), field_name, plaintext);
            self.entries
                .write()
                .map_err(|_| ProblemDetails::from_code("aifina.infra.lock", "pii vault poisoned"))?
                .insert(
                    token_id.clone(),
                    SealedPiiEntry {
                        org_id: ctx.org_id.to_string(),
                        subject_id: subject_id.to_owned(),
                        nonce: nonce_bytes,
                        ciphertext,
                    },
                );
            Ok(PiiVaultToken {
                token_id,
                subject_id: subject_id.to_owned(),
                blind_index_hex,
            })
        })
    }

    fn unseal_field<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        token_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, ProblemDetails>> {
        Box::pin(async move {
            let guard = self
                .entries
                .read()
                .map_err(|_| ProblemDetails::from_code("aifina.infra.lock", "pii vault poisoned"))?;
            let Some(entry) = guard.get(token_id) else {
                return Ok(None);
            };
            if entry.org_id != ctx.org_id.as_str() {
                return Ok(None);
            }
            let org_key = self.derive_org_key(ctx.org_id.as_str());
            let cipher = ChaCha20Poly1305::new(org_key.as_slice().into());
            let plain = cipher
                .decrypt(Nonce::from_slice(&entry.nonce), entry.ciphertext.as_slice())
                .map_err(|_| {
                    ProblemDetails::from_code("aifina.pii.decrypt_failed", "AEAD decrypt failed")
                        .with_status(500)
                })?;
            let text = String::from_utf8(plain).map_err(|_| {
                ProblemDetails::from_code("aifina.pii.utf8_failed", "decrypted PII not UTF-8")
                    .with_status(500)
            })?;
            Ok(Some(text))
        })
    }

    fn blind_index<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        field_name: &'a str,
        value: &'a str,
    ) -> BoxFuture<'a, Result<String, ProblemDetails>> {
        Box::pin(async move {
            Ok(self.compute_blind_index(ctx.org_id.as_str(), field_name, value))
        })
    }

    fn shred_subject<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        subject_id: &'a str,
    ) -> BoxFuture<'a, Result<u64, ProblemDetails>> {
        Box::pin(async move {
            let mut guard = self
                .entries
                .write()
                .map_err(|_| ProblemDetails::from_code("aifina.infra.lock", "pii vault poisoned"))?;
            let before = guard.len();
            guard.retain(|_, v| !(v.org_id == ctx.org_id.as_str() && v.subject_id == subject_id));
            Ok(u64::try_from(before.saturating_sub(guard.len())).unwrap_or(0))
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

/// Runtime container bundling the embedded [`AifinaHost`], policy resolver, SQLite store, and outbox mirror.
pub struct ApiSdkRuntime {
    /// Embedded modular SDK host.
    pub host: Arc<AifinaHost>,
    /// Live fail-closed policy snapshot resolver.
    pub policy_resolver: Arc<AifinaPolicySnapshotResolver>,
    /// Transactional outbox mirror recording all `Integration` events published via `EventBus`.
    pub outbox: Arc<InMemoryOutboxPort>,
    /// Persistent SQLite 3.54 `STRICT` store backing all 20 domain ports.
    pub sqlite_store: Arc<SqliteSdkStore>,
}

impl ApiSdkRuntime {
    /// Builds and boots [`ApiSdkRuntime`] using an explicit persistent [`SqliteSdkStore`].
    pub fn build_with_sqlite(
        authz: AuthzRuntime,
        clock_fn: Arc<dyn Fn() -> i64 + Send + Sync>,
        ws_hub: Arc<WsIntentHub>,
        custody: Arc<dyn FileCustodyPort>,
        pii_vault: Arc<PiiVaultRuntime>,
        sqlite_store: Arc<SqliteSdkStore>,
        config: AifinaRuntimeConfig,
    ) -> Result<Self, ProblemDetails> {
        let policy_resolver = Arc::new(AifinaPolicySnapshotResolver::new(authz, clock_fn));
        let outbox = Arc::new(InMemoryOutboxPort::default());
        let host_handle = Arc::new(CoreErpHostHandle::default());
        let core_mod = Arc::new(core_shell_module()?);
        let core_erp_mod = Arc::new(core_erp_module(
            Arc::clone(&sqlite_store),
            Arc::clone(&host_handle),
        )?);
        let enterprise_mod = Arc::new(aifina_config_enterprise::sdk_module::enterprise_module()?);

        let host = Arc::new(
            AifinaHost::builder()
                .with_runtime_config(config)
                .with_policy_resolver(Arc::clone(&policy_resolver) as Arc<dyn PolicySnapshotProvider>)
                .with_idempotency_store(Arc::new(InMemoryIdempotencyStore::default()))
                .with_outbox(Arc::clone(&outbox) as _)
                .with_inbox(Arc::new(InMemoryInboxPort::default()))
                .with_aifina_module(core_mod)
                .with_aifina_module(core_erp_mod)
                .with_aifina_module(enterprise_mod)
                .build()?,
        );
        host_handle.bind(&host);

        let di = host.services();
        crate::sdk_domain_adapters::register_sqlite_domain_ports(&di, &sqlite_store)?;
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
        di.register_default::<dyn FileCustodyPort>("storage.port", Arc::clone(&custody))?;
        di.register_default::<dyn RealtimeIntentPort>(
            "eco.realtime_intent",
            Arc::new(WsRealtimeIntentAdapter {
                ws_hub: Arc::clone(&ws_hub),
            }),
        )?;
        di.register_default::<dyn WormArchivePort>(
            "eco.worm_archive",
            Arc::new(CustodyWormArchiveAdapter { custody }),
        )?;
        di.register_default::<dyn PiiVaultPort>(
            "eco.pii_vault",
            Arc::new(HostPiiVaultAdapter::new(pii_vault)),
        )?;

        host.event_bus()
            .register_subscriber(None, Arc::new(WsIntentEventSubscriber::new(ws_hub)))?;

        block_on_sync(host.boot_all())?;
        block_on_sync(host.ready_all())?;

        Ok(Self {
            host,
            policy_resolver,
            outbox,
            sqlite_store,
        })
    }

    /// Builds, wires default SQLite-backed domain ports + ecosystem ports, registers core/ERP/enterprise
    /// modules, and boots the embedded [`AifinaHost`] to `Ready`.
    pub fn build_default(
        authz: AuthzRuntime,
        clock_fn: Arc<dyn Fn() -> i64 + Send + Sync>,
        ws_hub: Arc<WsIntentHub>,
        custody: Arc<dyn FileCustodyPort>,
        config: AifinaRuntimeConfig,
    ) -> Result<Self, ProblemDetails> {
        let sqlite_store = Arc::new(SqliteSdkStore::open_in_memory(Arc::clone(&custody))?);
        let pii_vault = Arc::new(PiiVaultRuntime::new_standalone_sqlite());
        Self::build_with_sqlite(authz, clock_fn, ws_hub, custody, pii_vault, sqlite_store, config)
    }

    /// Dynamically registers, boots, and readies an additional module on the running host.
    pub fn register_and_boot_module(
        &self,
        module: Arc<dyn ErpModule>,
    ) -> Result<(), ProblemDetails> {
        self.host.register_module(module)?;
        block_on_sync(self.host.boot_all())?;
        block_on_sync(self.host.ready_all())?;
        Ok(())
    }

    /// Dynamically registers, boots, and readies a full 1C-grade [`BuiltAifinaModule`].
    pub fn register_and_boot_aifina_module(
        &self,
        module: Arc<BuiltAifinaModule>,
    ) -> Result<(), ProblemDetails> {
        self.host.register_aifina_module(module)?;
        block_on_sync(self.host.boot_all())?;
        block_on_sync(self.host.ready_all())?;
        Ok(())
    }
}
