//! Host runtime bridge for dynamic `aifina:sdk/plugin@1.0.0` WASM plugins.
//!
//! Enforces strict zero-float pre-validation (`422 WASM_FLOAT_FORBIDDEN`),
//! banned WASI imports (zero FS/sockets/HTTP/CLI/clocks/random), per-call
//! fuel & epoch limits, capability-gated host callbacks, and immediate
//! kill-switch revocation via `AtomicU8` (`PluginRuntimeState`).

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use aifina_core::ProblemDetails;
use erp_sdk_wasm_host::wasmparser::{self, Parser, Payload};
use erp_sdk_wasm_host::wasmtime::{self, Store, Trap, component::Component};
use erp_sdk_wasm_host::{
    HOOK_FUEL_BUDGET, HostStoreState, INIT_FUEL_BUDGET, MAX_HOOK_WASM_BYTES,
    PluginCapabilityWhitelist, PluginRuntimeState, PolicyViolation, WasmHostRuntime, WorkloadClass,
    create_sandboxed_store, map_trap_to_rfc9457, validate_wasm_policy,
};

use crate::map_policy_violation_to_problem;

/// Canonical WIT world identifier for dynamic AiFina SDK plugins.
pub const CANONICAL_AIFINA_PLUGIN_WORLD: &str = "aifina:sdk/plugin@1.0.0";

/// Error code emitted when a revoked plugin is invoked.
pub const WASM_MODULE_REVOKED_CODE: &str = "aifina.wasm.module_revoked";

/// Error code emitted when a plugin exhausts its Wasmtime fuel budget.
pub const WASM_FUEL_EXHAUSTED_CODE: &str = "aifina.wasm.fuel_exhausted";

mod bindings {
    erp_sdk_wasm_host::wasmtime::component::bindgen!({
        path: "../../contracts/wit/aifina-sdk-plugin-1.0.wit",
        world: "plugin",
        wasmtime_crate: erp_sdk_wasm_host::wasmtime,
    });
}

/// Optional host callback invoked when a plugin calls `host-callbacks.read-entity`.
pub type EntityReadCallback = Arc<dyn Fn(&str, &str, u64) -> Result<String, String> + Send + Sync>;

/// Optional host callback invoked when a plugin calls `host-callbacks.query-register`.
pub type RegisterQueryCallback =
    Arc<dyn Fn(&str, &str, u64) -> Result<String, String> + Send + Sync>;

/// Sandbox store wrapper combining `HostStoreState` with capability-gated callbacks.
pub struct PluginStoreData {
    host: HostStoreState,
    whitelist: PluginCapabilityWhitelist,
    on_read_entity: Option<EntityReadCallback>,
    on_query_register: Option<RegisterQueryCallback>,
}

impl bindings::aifina::sdk::host_callbacks::Host for PluginStoreData {
    fn read_entity(
        &mut self,
        entity_key: String,
        id: String,
        policy_epoch: u64,
    ) -> Result<String, String> {
        self.whitelist
            .check_read_entity(&entity_key, policy_epoch)
            .map_err(|p| p.code.to_owned())?;
        if let Some(cb) = &self.on_read_entity {
            cb(&entity_key, &id, policy_epoch)
        } else {
            Err("WASM_ENTITY_READ_UNAVAILABLE".to_owned())
        }
    }

    fn query_register(
        &mut self,
        register_key: String,
        params_jcs: String,
        policy_epoch: u64,
    ) -> Result<String, String> {
        self.whitelist
            .check_query_register(&register_key, policy_epoch)
            .map_err(|p| p.code.to_owned())?;
        if let Some(cb) = &self.on_query_register {
            cb(&register_key, &params_jcs, policy_epoch)
        } else {
            Err("WASM_REGISTER_QUERY_UNAVAILABLE".to_owned())
        }
    }

    fn trace(&mut self, level: String, message: String) {
        let _ = (level, message);
    }
}

fn validate_plugin_imports(bytes: &[u8]) -> Result<(), ProblemDetails> {
    validate_wasm_policy(bytes, MAX_HOOK_WASM_BYTES, true)
        .map_err(|e| map_policy_violation_to_problem(&e))?;
    let invalid = |e: wasmparser::BinaryReaderError| {
        map_policy_violation_to_problem(&PolicyViolation::InvalidBinary(e.to_string()))
    };
    let check = |name: &str| -> Result<(), ProblemDetails> {
        if name.starts_with("wasi:clocks/")
            || name.starts_with("wasi:random/")
            || name.starts_with("wasi:filesystem/")
            || name.starts_with("wasi:sockets/")
            || name.starts_with("wasi:http/")
            || name.starts_with("wasi:cli/")
        {
            return Err(map_policy_violation_to_problem(
                &PolicyViolation::ForbiddenImport {
                    import_name: name.to_owned(),
                },
            ));
        }
        Ok(())
    };
    for payload in Parser::new(0).parse_all(bytes) {
        match payload.map_err(invalid)? {
            Payload::ComponentImportSection(imports) => {
                for imp in imports {
                    let name = imp.map_err(invalid)?.name;
                    check(&name.full_name())?;
                    if let Some(implements) = name.full_implements() {
                        check(&implements)?;
                    }
                }
            }
            Payload::ImportSection(imports) => {
                for imp in imports.into_imports() {
                    check(imp.map_err(invalid)?.module)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Instantiated, policy-validated dynamic `aifina:sdk/plugin@1.0.0` WASM component.
pub struct WasmPluginInstance {
    runtime: Arc<WasmHostRuntime>,
    guest: bindings::PluginPre<PluginStoreData>,
    whitelist: PluginCapabilityWhitelist,
    kill_state: Arc<AtomicU8>,
    fuel_budget: u64,
    size_kib: u64,
    org_id: String,
    on_read_entity: Option<EntityReadCallback>,
    on_query_register: Option<RegisterQueryCallback>,
}

impl WasmPluginInstance {
    /// Validates (`422 WASM_FLOAT_FORBIDDEN` + banned WASI imports), compiles, and links
    /// a dynamic plugin component bound to `runtime` and `kill_state`.
    pub fn load(
        runtime: Arc<WasmHostRuntime>,
        wasm_bytes: &[u8],
        whitelist: PluginCapabilityWhitelist,
        kill_state: Arc<AtomicU8>,
        org_id: impl Into<String>,
        fuel_budget: Option<u64>,
    ) -> Result<Self, ProblemDetails> {
        validate_plugin_imports(wasm_bytes)?;
        let component = Component::from_binary(runtime.hook_engine(), wasm_bytes).map_err(|e| {
            ProblemDetails::from_code("aifina.wasm.compile_failed", e.to_string()).with_status(422)
        })?;
        let mut linker = wasmtime::component::Linker::<PluginStoreData>::new(runtime.hook_engine());
        bindings::aifina::sdk::host_callbacks::add_to_linker::<
            PluginStoreData,
            wasmtime::component::HasSelf<PluginStoreData>,
        >(&mut linker, |state| state)
        .map_err(|e| {
            ProblemDetails::from_code("aifina.wasm.linker_failed", e.to_string()).with_status(500)
        })?;
        let pre = linker.instantiate_pre(&component).map_err(|e| {
            ProblemDetails::from_code("aifina.wasm.instantiate_failed", e.to_string())
                .with_status(422)
        })?;
        let guest = bindings::PluginPre::new(pre).map_err(|e| {
            ProblemDetails::from_code("aifina.wasm.world_mismatch", e.to_string()).with_status(422)
        })?;
        let size_kib = (wasm_bytes.len() as u64).div_ceil(1024);
        Ok(Self {
            runtime,
            guest,
            whitelist,
            kill_state,
            fuel_budget: fuel_budget.unwrap_or(HOOK_FUEL_BUDGET),
            size_kib,
            org_id: org_id.into(),
            on_read_entity: None,
            on_query_register: None,
        })
    }

    /// Attaches an optional capability-gated entity reader callback.
    #[must_use]
    pub fn with_entity_reader(mut self, cb: EntityReadCallback) -> Self {
        self.on_read_entity = Some(cb);
        self
    }

    /// Attaches an optional capability-gated register query callback.
    #[must_use]
    pub fn with_register_reader(mut self, cb: RegisterQueryCallback) -> Self {
        self.on_query_register = Some(cb);
        self
    }

    /// Immediately revokes this plugin instance via its lock-free `AtomicU8` kill flag.
    pub fn revoke(&self) {
        self.kill_state
            .store(PluginRuntimeState::HardRevoked as u8, Ordering::SeqCst);
    }

    /// Returns `true` when this instance has been revoked or parked.
    #[must_use]
    pub fn is_revoked(&self) -> bool {
        self.kill_state.load(Ordering::Acquire) != PluginRuntimeState::Active as u8
    }

    fn check_active(&self) -> Result<(), ProblemDetails> {
        if self.is_revoked() || self.whitelist.revoked {
            return Err(ProblemDetails::from_code(
                WASM_MODULE_REVOKED_CODE,
                "WASM plugin execution blocked: module is revoked",
            )
            .with_status(403));
        }
        Ok(())
    }

    fn open_store(&self) -> Result<Store<PluginStoreData>, ProblemDetails> {
        let host_store = create_sandboxed_store(
            self.runtime.hook_engine(),
            WorkloadClass::MicroHook,
            self.org_id.clone(),
            0,
            [0; 32],
            Arc::clone(&self.kill_state),
        )
        .map_err(|e| {
            ProblemDetails::from_code("aifina.wasm.store_unavailable", e.to_string())
                .with_status(503)
        })?;
        let data = PluginStoreData {
            host: host_store.into_data(),
            whitelist: self.whitelist.clone(),
            on_read_entity: self.on_read_entity.clone(),
            on_query_register: self.on_query_register.clone(),
        };
        let mut store = Store::new(self.runtime.hook_engine(), data);
        let started = Instant::now();
        store.data_mut().host.wall_deadline =
            Some(started + Duration::from_millis(WorkloadClass::MicroHook.epoch_deadline_ticks()));
        store.set_epoch_deadline(1);
        store.set_fuel(INIT_FUEL_BUDGET).map_err(|e| {
            ProblemDetails::from_code("aifina.wasm.fuel_error", e.to_string()).with_status(500)
        })?;
        store.epoch_deadline_callback(|s| {
            if s.data().host.kill_state.load(Ordering::Acquire) != PluginRuntimeState::Active as u8
            {
                return Err(Trap::Interrupt.into());
            }
            if let Some(dl) = s.data().host.wall_deadline
                && Instant::now() >= dl
            {
                return Err(Trap::Interrupt.into());
            }
            Ok(wasmtime::UpdateDeadline::Continue(1))
        });
        Ok(store)
    }

    fn map_err(
        &self,
        err: wasmtime::Error,
        store: &Store<PluginStoreData>,
        started: Instant,
        op: &str,
    ) -> ProblemDetails {
        if let Some(Trap::OutOfFuel) = err.downcast_ref::<Trap>() {
            return ProblemDetails::from_code(
                WASM_FUEL_EXHAUSTED_CODE,
                format!(
                    "WASM plugin exhausted fuel budget ({}) during {op}",
                    self.fuel_budget
                ),
            )
            .with_status(422)
            .with_hint("Reduce guest loop work or avoid unbounded computation.");
        }
        if let Some(Trap::Interrupt) = err.downcast_ref::<Trap>() {
            let revoked = store.data().host.kill_state.load(Ordering::Acquire)
                != PluginRuntimeState::Active as u8;
            if revoked {
                return ProblemDetails::from_code(
                    WASM_MODULE_REVOKED_CODE,
                    format!("WASM plugin terminated by kill-switch during {op}"),
                )
                .with_status(403);
            }
        }
        let dummy_host = create_sandboxed_store(
            self.runtime.hook_engine(),
            WorkloadClass::MicroHook,
            self.org_id.clone(),
            0,
            [0; 32],
            Arc::clone(&self.kill_state),
        );
        if let Ok(hs) = dummy_host {
            let p = map_trap_to_rfc9457(
                &err,
                &hs,
                self.fuel_budget,
                self.size_kib,
                started.elapsed(),
                "wasm_plugin",
                op,
            );
            return ProblemDetails::from_code(p.code, p.detail)
                .with_status(p.status)
                .with_retryable(p.retryable)
                .with_hint(p.hint);
        }
        ProblemDetails::from_code("aifina.wasm.trap", err.to_string()).with_status(422)
    }

    fn call<R>(
        &self,
        op: &str,
        invoke: impl FnOnce(&bindings::Plugin, &mut Store<PluginStoreData>) -> wasmtime::Result<R>,
    ) -> Result<R, ProblemDetails> {
        self.check_active()?;
        let started = Instant::now();
        let mut store = self.open_store()?;
        let instance = self
            .guest
            .instantiate(&mut store)
            .map_err(|e| self.map_err(e, &store, started, op))?;
        store
            .set_fuel(self.fuel_budget)
            .map_err(|e| self.map_err(e, &store, started, op))?;
        invoke(&instance, &mut store).map_err(|e| self.map_err(e, &store, started, op))
    }

    /// Invokes `plugin-lifecycle.describe-manifest`.
    pub fn describe_manifest(&self) -> Result<String, ProblemDetails> {
        self.call("describe_manifest", |inst, store| {
            inst.aifina_sdk_plugin_lifecycle()
                .call_describe_manifest(store)
        })
    }

    /// Invokes `plugin-lifecycle.describe-metadata`.
    pub fn describe_metadata(&self) -> Result<String, ProblemDetails> {
        self.call("describe_metadata", |inst, store| {
            inst.aifina_sdk_plugin_lifecycle()
                .call_describe_metadata(store)
        })
    }

    /// Invokes `plugin-lifecycle.handle-command`.
    pub fn handle_command(
        &self,
        command_key: &str,
        payload_jcs: &str,
        tenant_ctx_jcs: &str,
    ) -> Result<String, ProblemDetails> {
        let res = self.call("handle_command", |inst, store| {
            inst.aifina_sdk_plugin_lifecycle().call_handle_command(
                store,
                command_key,
                payload_jcs,
                tenant_ctx_jcs,
            )
        })?;
        res.map_err(|e| ProblemDetails::from_code("aifina.wasm.command_error", e).with_status(422))
    }

    /// Invokes `plugin-lifecycle.on-event`.
    pub fn on_event(
        &self,
        event_envelope_jcs: &str,
        tenant_ctx_jcs: &str,
    ) -> Result<(), ProblemDetails> {
        let res = self.call("on_event", |inst, store| {
            inst.aifina_sdk_plugin_lifecycle().call_on_event(
                store,
                event_envelope_jcs,
                tenant_ctx_jcs,
            )
        })?;
        res.map_err(|e| ProblemDetails::from_code("aifina.wasm.event_error", e).with_status(422))
    }

    /// Invokes `posting-hook.before-post`.
    pub fn before_post(&self, doc_jcs: &str, ctx_jcs: &str) -> Result<(), ProblemDetails> {
        let res = self.call("before_post", |inst, store| {
            inst.aifina_sdk_posting_hook()
                .call_before_post(store, doc_jcs, ctx_jcs)
        })?;
        res.map_err(|e| {
            ProblemDetails::from_code("aifina.wasm.before_post_rejected", e).with_status(422)
        })
    }

    /// Invokes `posting-hook.build-movements`.
    pub fn build_movements(&self, doc_jcs: &str, ctx_jcs: &str) -> Result<String, ProblemDetails> {
        let res = self.call("build_movements", |inst, store| {
            inst.aifina_sdk_posting_hook()
                .call_build_movements(store, doc_jcs, ctx_jcs)
        })?;
        res.map_err(|e| {
            ProblemDetails::from_code("aifina.wasm.build_movements_error", e).with_status(422)
        })
    }

    /// Invokes `posting-hook.after-post`.
    pub fn after_post(&self, doc_jcs: &str, ctx_jcs: &str) -> Result<(), ProblemDetails> {
        let res = self.call("after_post", |inst, store| {
            inst.aifina_sdk_posting_hook()
                .call_after_post(store, doc_jcs, ctx_jcs)
        })?;
        res.map_err(|e| {
            ProblemDetails::from_code("aifina.wasm.after_post_error", e).with_status(422)
        })
    }

    /// Invokes `posting-hook.before-unpost`.
    pub fn before_unpost(&self, doc_jcs: &str, ctx_jcs: &str) -> Result<(), ProblemDetails> {
        let res = self.call("before_unpost", |inst, store| {
            inst.aifina_sdk_posting_hook()
                .call_before_unpost(store, doc_jcs, ctx_jcs)
        })?;
        res.map_err(|e| {
            ProblemDetails::from_code("aifina.wasm.before_unpost_rejected", e).with_status(422)
        })
    }

    /// Invokes `posting-hook.validate-document`.
    pub fn validate_document(
        &self,
        doc_jcs: &str,
        ctx_jcs: &str,
    ) -> Result<String, ProblemDetails> {
        let res = self.call("validate_document", |inst, store| {
            inst.aifina_sdk_posting_hook()
                .call_validate_document(store, doc_jcs, ctx_jcs)
        })?;
        res.map_err(|e| {
            ProblemDetails::from_code("aifina.wasm.validation_error", e).with_status(422)
        })
    }
}
