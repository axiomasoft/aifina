//! Bridge mounting dynamic `aifina:sdk/plugin@1.0.0` WASM plugins into [`ApiSdkRuntime`]
//! with strict zero-float pre-validation (`422 WASM_FLOAT_FORBIDDEN`), fuel limits,
//! `reghub_killswitch` & `ModuleEpoch` instant revocation, and typed posting-hook deltas.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::AtomicU8;

use aifina_core::{
    CommandReceiptId, CurrencyCode, EventEnvelope, Money, ProblemDetails, QtyMicro, TenantCtx,
    TrustTier, canonicalize_jcs_string,
};
use aifina_ports::{BoxFuture, CommandEnvelope, CommandReceipt};
use aifina_sdk::aifina_sdk_metadata::{AccumulationRegisterBuilder, field_text};
use aifina_sdk::aifina_sdk_workflow::{
    AccumulationDelta, DocumentPostingHook, PostingCommitPlan, PostingContext, RegisterSign,
};
use aifina_sdk::erp_sdk_ports::{ErasedCommandHandler, EventSubscriber};
use aifina_sdk::{AifinaModuleBuilder, BuiltAifinaModule};
use aifina_wasm_host::{
    DeploymentProfile, PluginCapabilityWhitelist, WASM_MODULE_REVOKED_CODE, WasmHostRuntime,
    WasmPluginInstance,
};
use arc_swap::ArcSwap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Parsed manifest returned by `plugin-lifecycle.describe-manifest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmPluginManifest {
    /// Canonical module identifier.
    pub module_id: String,
    /// SemVer version string.
    pub version: String,
    /// Human-readable display name.
    pub name: String,
    /// Short summary description.
    #[serde(default)]
    pub description: String,
    /// Document kinds intercepted by posting hooks.
    #[serde(default)]
    pub doc_kinds: Vec<String>,
    /// Command keys dispatched to `handle-command`.
    #[serde(default)]
    pub commands: Vec<String>,
    /// Event topic patterns dispatched to `on-event`.
    #[serde(default)]
    pub event_topics: Vec<String>,
}

/// Optional metadata descriptor returned by `plugin-lifecycle.describe-metadata`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WasmMetadataDescriptor {
    #[serde(default)]
    registers: Vec<WasmRegisterDescriptor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WasmRegisterDescriptor {
    key: String,
    #[serde(default)]
    title: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WasmPluginMoney {
    minor: i64,
    currency: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WasmPluginMovement {
    register_key: String,
    record_kind: String,
    amount: WasmPluginMoney,
    #[serde(default)]
    qty_micro: i64,
    #[serde(default)]
    dimensions: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WasmPluginPostingDelta {
    #[serde(default)]
    movements: Vec<WasmPluginMovement>,
}

/// Summary receipt returned after hot-loading a dynamic WASM plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmPluginRegistration {
    /// Registered module identifier.
    pub module_id: String,
    /// SemVer version.
    pub version: String,
    /// Human-readable display name.
    pub name: String,
    /// Intercepted document kinds.
    pub doc_kinds: Vec<String>,
    /// Registered command keys.
    pub commands: Vec<String>,
    /// Subscribed event topic patterns.
    pub event_topics: Vec<String>,
    /// Declared register keys.
    pub registers: Vec<String>,
}

fn revoked_problem(module_id: &str) -> ProblemDetails {
    ProblemDetails::from_code(
        WASM_MODULE_REVOKED_CODE,
        format!("WASM plugin `{module_id}` is revoked or parked by kill-switch"),
    )
    .with_status(403)
}

fn check_killswitch(
    module_id: &str,
    instance: &WasmPluginInstance,
    killswitch: &ArcSwap<aifina_reghub::FourBarrierKillSwitchCoordinator>,
) -> Result<Option<aifina_reghub::InFlightGuard>, ProblemDetails> {
    if instance.is_revoked() {
        return Err(revoked_problem(module_id));
    }
    let ks = killswitch.load();
    if ks.module_epochs_map().contains_key(module_id) {
        let (guard, _flag, _gen) = ks
            .acquire_in_flight(module_id)
            .map_err(|_| revoked_problem(module_id))?;
        return Ok(Some(guard));
    }
    Ok(None)
}

/// Adapts a dynamic [`WasmPluginInstance`] into an SDK [`DocumentPostingHook`].
pub struct WasmPostingHookAdapter {
    hook_id: String,
    module_id: String,
    doc_kinds: Vec<String>,
    instance: Arc<WasmPluginInstance>,
    killswitch: Arc<ArcSwap<aifina_reghub::FourBarrierKillSwitchCoordinator>>,
}

impl DocumentPostingHook for WasmPostingHookAdapter {
    fn hook_id(&self) -> &str {
        &self.hook_id
    }

    fn doc_kinds(&self) -> &[String] {
        &self.doc_kinds
    }

    fn priority(&self) -> i32 {
        200
    }

    fn before_validate<'a>(
        &'a self,
        ctx: &'a PostingContext,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let _guard = check_killswitch(&self.module_id, &self.instance, &self.killswitch)?;
            let doc_jcs = canonicalize_jcs_string(&ctx.payload).map_err(|e| {
                ProblemDetails::from_code("aifina.wasm.invalid_payload", e.to_string())
                    .with_status(422)
            })?;
            let ctx_jcs = canonicalize_jcs_string(&json!({
                "tenantId": ctx.tenant_ctx.tenant_id.as_str(),
                "orgId": ctx.tenant_ctx.org_id.as_str(),
                "docKind": ctx.doc_kind,
                "documentId": ctx.document_id.as_str(),
                "economicDate": ctx.economic_date.to_string(),
                "policyEpoch": ctx.tenant_ctx.policy_epoch,
            }))
            .map_err(|e| {
                ProblemDetails::from_code("aifina.wasm.invalid_context", e.to_string())
                    .with_status(422)
            })?;
            self.instance.before_post(&doc_jcs, &ctx_jcs)
        })
    }

    fn build_posting_plan<'a>(
        &'a self,
        ctx: &'a PostingContext,
    ) -> BoxFuture<'a, Result<PostingCommitPlan, ProblemDetails>> {
        Box::pin(async move {
            let _guard = check_killswitch(&self.module_id, &self.instance, &self.killswitch)?;
            let doc_jcs = canonicalize_jcs_string(&ctx.payload).map_err(|e| {
                ProblemDetails::from_code("aifina.wasm.invalid_payload", e.to_string())
                    .with_status(422)
            })?;
            let ctx_jcs = canonicalize_jcs_string(&json!({
                "tenantId": ctx.tenant_ctx.tenant_id.as_str(),
                "orgId": ctx.tenant_ctx.org_id.as_str(),
                "docKind": ctx.doc_kind,
                "documentId": ctx.document_id.as_str(),
                "economicDate": ctx.economic_date.to_string(),
                "policyEpoch": ctx.tenant_ctx.policy_epoch,
            }))
            .map_err(|e| {
                ProblemDetails::from_code("aifina.wasm.invalid_context", e.to_string())
                    .with_status(422)
            })?;
            self.instance.before_post(&doc_jcs, &ctx_jcs)?;
            let raw_delta = self.instance.build_movements(&doc_jcs, &ctx_jcs)?;
            let parsed: WasmPluginPostingDelta = serde_json::from_str(&raw_delta).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.wasm.invalid_delta",
                    format!("invalid delta JSON from `{}`: {e}", self.module_id),
                )
                .with_status(422)
            })?;

            let mut accumulation_deltas = Vec::with_capacity(parsed.movements.len());
            for mv in parsed.movements {
                let currency = CurrencyCode::parse(&mv.amount.currency).map_err(|e| {
                    ProblemDetails::from_code("aifina.wasm.invalid_currency", e.to_string())
                        .with_status(422)
                })?;
                let amount = Money::new(mv.amount.minor, currency).map_err(|e| {
                    ProblemDetails::from_code("aifina.wasm.invalid_amount", e.to_string())
                        .with_status(422)
                })?;
                let sign = match mv.record_kind.as_str() {
                    "expense" => RegisterSign::Expense,
                    _ => RegisterSign::Receipt,
                };
                let dimensions: BTreeMap<String, String> = mv
                    .dimensions
                    .into_iter()
                    .map(|(k, v)| {
                        let s = match v {
                            Value::String(st) => st,
                            other => other.to_string(),
                        };
                        (k, s)
                    })
                    .collect();
                let mut money_deltas = BTreeMap::new();
                money_deltas.insert("amount".to_owned(), amount);
                let mut qty_deltas = BTreeMap::new();
                if mv.qty_micro != 0 {
                    qty_deltas.insert("qty".to_owned(), QtyMicro(mv.qty_micro));
                }
                accumulation_deltas.push(AccumulationDelta {
                    register_key: mv.register_key,
                    sign,
                    dimensions,
                    money_deltas,
                    qty_deltas,
                });
            }

            Ok(PostingCommitPlan {
                document_id: ctx.document_id.clone(),
                doc_kind: ctx.doc_kind.clone(),
                economic_date: ctx.economic_date,
                ledger_legs: Vec::new(),
                accumulation_deltas,
                info_writes: Vec::new(),
                document_links: Vec::new(),
            })
        })
    }

    fn on_unpost<'a>(
        &'a self,
        ctx: &'a PostingContext,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let _guard = check_killswitch(&self.module_id, &self.instance, &self.killswitch)?;
            let doc_jcs = canonicalize_jcs_string(&ctx.payload).map_err(|e| {
                ProblemDetails::from_code("aifina.wasm.invalid_payload", e.to_string())
                    .with_status(422)
            })?;
            let ctx_jcs = canonicalize_jcs_string(&json!({
                "orgId": ctx.tenant_ctx.org_id.as_str(),
                "docKind": ctx.doc_kind,
                "documentId": ctx.document_id.as_str(),
            }))
            .map_err(|e| {
                ProblemDetails::from_code("aifina.wasm.invalid_context", e.to_string())
                    .with_status(422)
            })?;
            self.instance.before_unpost(&doc_jcs, &ctx_jcs)
        })
    }
}

/// Adapts a dynamic plugin command into an SDK [`ErasedCommandHandler`].
pub struct WasmCommandHandler {
    module_id: String,
    command_key: String,
    instance: Arc<WasmPluginInstance>,
    killswitch: Arc<ArcSwap<aifina_reghub::FourBarrierKillSwitchCoordinator>>,
}

impl ErasedCommandHandler for WasmCommandHandler {
    fn command_key(&self) -> &str {
        &self.command_key
    }

    fn required_ability(&self) -> Option<&str> {
        None
    }

    fn handle_erased<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            let _guard = check_killswitch(&self.module_id, &self.instance, &self.killswitch)?;
            let payload_jcs = canonicalize_jcs_string(&cmd.payload).map_err(|e| {
                ProblemDetails::from_code("aifina.wasm.invalid_payload", e.to_string())
                    .with_status(422)
            })?;
            let ctx_jcs = canonicalize_jcs_string(&json!({
                "tenantId": ctx.tenant_id.as_str(),
                "orgId": ctx.org_id.as_str(),
                "actorId": ctx.actor_id.as_str(),
                "policyEpoch": ctx.policy_epoch,
            }))
            .map_err(|e| {
                ProblemDetails::from_code("aifina.wasm.invalid_context", e.to_string())
                    .with_status(422)
            })?;
            let raw = self
                .instance
                .handle_command(&self.command_key, &payload_jcs, &ctx_jcs)?;
            let data: Value = serde_json::from_str(&raw).unwrap_or_else(|_| Value::String(raw));
            Ok(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 200,
                data,
                idempotency_replayed: false,
            })
        })
    }
}

/// Adapts a dynamic plugin event listener into an SDK [`EventSubscriber`].
pub struct WasmEventSubscriber {
    subscriber_id: String,
    module_id: String,
    topics: Vec<String>,
    instance: Arc<WasmPluginInstance>,
    killswitch: Arc<ArcSwap<aifina_reghub::FourBarrierKillSwitchCoordinator>>,
}

impl EventSubscriber for WasmEventSubscriber {
    fn subscriber_id(&self) -> &str {
        &self.subscriber_id
    }

    fn topic_patterns(&self) -> &[String] {
        &self.topics
    }

    fn on_event<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        event: &'a EventEnvelope,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let _guard = check_killswitch(&self.module_id, &self.instance, &self.killswitch)?;
            let env_jcs = canonicalize_jcs_string(event).map_err(|e| {
                ProblemDetails::from_code("aifina.wasm.invalid_event", e.to_string())
                    .with_status(422)
            })?;
            let ctx_jcs = canonicalize_jcs_string(&json!({
                "tenantId": ctx.tenant_id.as_str(),
                "orgId": ctx.org_id.as_str(),
                "policyEpoch": ctx.policy_epoch,
            }))
            .map_err(|e| {
                ProblemDetails::from_code("aifina.wasm.invalid_context", e.to_string())
                    .with_status(422)
            })?;
            self.instance.on_event(&env_jcs, &ctx_jcs)
        })
    }
}

/// Constructs a shared hardened [`WasmHostRuntime`] for dynamic SDK plugins.
pub fn init_wasm_runtime() -> Result<Arc<WasmHostRuntime>, ProblemDetails> {
    WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)
        .map(Arc::new)
        .map_err(|e| {
            ProblemDetails::from_code("aifina.wasm.runtime_unavailable", e.to_string())
                .with_status(503)
        })
}

/// Compiles, validates, wraps, and produces a [`BuiltAifinaModule`] ready for `register_and_boot_aifina_module`.
pub fn build_wasm_sdk_module(
    runtime: Arc<WasmHostRuntime>,
    wasm_bytes: &[u8],
    whitelist: PluginCapabilityWhitelist,
    killswitch: Arc<ArcSwap<aifina_reghub::FourBarrierKillSwitchCoordinator>>,
    fuel_budget: Option<u64>,
) -> Result<
    (
        WasmPluginRegistration,
        Arc<WasmPluginInstance>,
        Arc<BuiltAifinaModule>,
    ),
    ProblemDetails,
> {
    let kill_state = Arc::new(AtomicU8::new(0));
    let instance = Arc::new(WasmPluginInstance::load(
        runtime,
        wasm_bytes,
        whitelist,
        kill_state,
        "global",
        fuel_budget,
    )?);
    let manifest_raw = instance.describe_manifest()?;
    let manifest: WasmPluginManifest = serde_json::from_str(&manifest_raw).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.wasm.invalid_manifest",
            format!("invalid manifest JSON from WASM plugin: {e}"),
        )
        .with_status(422)
    })?;
    let meta_raw = instance
        .describe_metadata()
        .unwrap_or_else(|_| "{}".to_owned());
    let meta: WasmMetadataDescriptor = serde_json::from_str(&meta_raw).unwrap_or_default();

    let mut builder = AifinaModuleBuilder::new(&manifest.module_id, &manifest.version)
        .name(&manifest.name)
        .description(&manifest.description)
        .trust_tier(TrustTier::Community)
        .capability("wasm.plugin");

    let mut registers = Vec::new();
    for reg in &meta.registers {
        let title = if reg.title.trim().is_empty() {
            reg.key.as_str()
        } else {
            reg.title.as_str()
        };
        let spec = AccumulationRegisterBuilder::new(&reg.key, title)
            .balances()
            .dimension(field_text("source", "Source", 64, false))
            .qty_resource("qty", "Quantity")
            .money_resource("amount", "Amount")
            .build()?;
        builder = builder.accumulation_register(spec);
        registers.push(reg.key.clone());
    }

    if !manifest.doc_kinds.is_empty() {
        builder = builder.posting_hook(Arc::new(WasmPostingHookAdapter {
            hook_id: format!("{}.posting_hook", manifest.module_id),
            module_id: manifest.module_id.clone(),
            doc_kinds: manifest.doc_kinds.clone(),
            instance: Arc::clone(&instance),
            killswitch: Arc::clone(&killswitch),
        }));
    }

    for cmd in &manifest.commands {
        builder = builder.erased_command(Arc::new(WasmCommandHandler {
            module_id: manifest.module_id.clone(),
            command_key: cmd.clone(),
            instance: Arc::clone(&instance),
            killswitch: Arc::clone(&killswitch),
        }));
    }

    if !manifest.event_topics.is_empty() {
        builder = builder.on_event(Arc::new(WasmEventSubscriber {
            subscriber_id: format!("{}.events", manifest.module_id),
            module_id: manifest.module_id.clone(),
            topics: manifest.event_topics.clone(),
            instance: Arc::clone(&instance),
            killswitch,
        }));
    }

    let built = Arc::new(builder.build()?);
    let registration = WasmPluginRegistration {
        module_id: manifest.module_id,
        version: manifest.version,
        name: manifest.name,
        doc_kinds: manifest.doc_kinds,
        commands: manifest.commands,
        event_topics: manifest.event_topics,
        registers,
    };
    Ok((registration, instance, built))
}
