//! Synchronous document hooks on the shared, epoch-ticked micro-hook engine.
use aifina_core::{
    AccountId, CurrencyCode, DocumentId, ExtensionId, Money, OrgId, PrefixedUlid, ProblemDetails,
    WireMoney,
};
use aifina_studio::hooks::lifecycle_runner::{HookFailure, PostingDelta, PostingLine};
use aifina_wasm_host::wasmparser::{self, Parser, Payload};
use aifina_wasm_host::wasmtime::{self, Store, Trap, component::Component};
use aifina_wasm_host::{
    HostStoreState, INIT_FUEL_BUDGET, MAX_HOOK_WASM_BYTES, PolicyViolation, WasmHostRuntime,
    WorkloadClass, create_sandboxed_store, map_trap_to_rfc9457, validate_wasm_policy,
};
use std::{
    sync::{Arc, atomic::AtomicU8},
    time::{Duration, Instant},
};

mod bindings {
    aifina_wasm_host::wasmtime::component::bindgen!({
        path: "../../contracts/wit/aifina-docs.wit",
        world: "doc-posting-hook",
        wasmtime_crate: aifina_wasm_host::wasmtime,
    });
}
use bindings::aifina::docs::types as wit;

fn validate_imports(bytes: &[u8]) -> Result<(), PolicyViolation> {
    validate_wasm_policy(bytes, MAX_HOOK_WASM_BYTES, true)?;
    let invalid = |e: wasmparser::BinaryReaderError| PolicyViolation::InvalidBinary(e.to_string());
    // The shared policy already forbids filesystem, sockets, and CLI environment.
    let check = |name: &str| {
        if name.starts_with("wasi:clocks/") || name.starts_with("wasi:random/") {
            return Err(PolicyViolation::ForbiddenImport {
                import_name: name.into(),
            });
        }
        Ok(())
    };
    for payload in Parser::new(0).parse_all(bytes) {
        match payload.map_err(invalid)? {
            Payload::ComponentImportSection(imports) => {
                for i in imports {
                    let name = i.map_err(invalid)?.name;
                    check(&name.full_name())?;
                    if let Some(implements) = name.full_implements() {
                        check(&implements)?;
                    }
                }
            }
            Payload::ImportSection(imports) => {
                for i in imports.into_imports() {
                    check(i.map_err(invalid)?.module)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Trusted document event and administrative revocation handle for a guest call.
pub struct PostingEvent<'a> {
    /// Installed extension being invoked.
    pub extension: &'a ExtensionId,
    /// Organization owning the posting.
    pub org: &'a OrgId,
    /// Document identity, lowered to its prefixed string.
    pub document: &'a DocumentId,
    /// Exact document total (an aggregate).
    pub total: WireMoney,
    /// Live runtime revocation state.
    pub kill_state: Arc<AtomicU8>,
}

/// A policy-checked component bound to the runtime that owns its epoch ticker.
pub struct PostingSandbox<'a> {
    runtime: &'a WasmHostRuntime,
    guest: bindings::DocPostingHookPre<HostStoreState>,
    size_kib: u64,
}

impl<'a> PostingSandbox<'a> {
    /// Validate imports before compilation and type-check both WIT exports before invocation.
    pub fn prepare(runtime: &'a WasmHostRuntime, bytes: &[u8]) -> wasmtime::Result<Self> {
        Self::prepare_with_context(runtime, bytes, "{}".into())
    }

    /// Link the optional read-only posting context to an immutable, prefetched JCS snapshot.
    pub fn prepare_with_context(
        runtime: &'a WasmHostRuntime,
        bytes: &[u8],
        context: String,
    ) -> wasmtime::Result<Self> {
        validate_imports(bytes)?;
        let component = Component::from_binary(runtime.hook_engine(), bytes)?;
        Self::link(runtime, component, bytes.len(), context)
    }

    /// Maps a [`Self::prepare`] / [`Self::prepare_with_context`] failure to canonical RFC 9457
    /// [`ProblemDetails`], returning `422 WASM_FLOAT_FORBIDDEN` for `f32`/`f64` opcodes or types.
    #[must_use]
    pub fn map_prepare_error(err: wasmtime::Error) -> ProblemDetails {
        if let Some(violation) = err.downcast_ref::<PolicyViolation>() {
            aifina_wasm_host::map_policy_violation_to_problem(violation)
        } else {
            crate::invalid(err)
        }
    }

    /// Validates, compiles, and links a posting hook component, returning structured RFC 9457
    /// errors (`422 WASM_FLOAT_FORBIDDEN` on float opcodes).
    pub fn prepare_checked(
        runtime: &'a WasmHostRuntime,
        bytes: &[u8],
        context: String,
    ) -> Result<Self, ProblemDetails> {
        Self::prepare_with_context(runtime, bytes, context).map_err(Self::map_prepare_error)
    }

    fn link(
        runtime: &'a WasmHostRuntime,
        component: Component,
        size: usize,
        context: String,
    ) -> wasmtime::Result<Self> {
        let mut linker = runtime.build_strict_linker(WorkloadClass::MicroHook)?;
        linker
            .instance("aifina:docs/context@1.0.0")?
            .func_wrap("snapshot", move |_, (): ()| Ok((context.clone(),)))?;
        let guest = bindings::DocPostingHookPre::new(linker.instantiate_pre(&component)?)?;
        Ok(Self {
            runtime,
            guest,
            size_kib: (size as u64).div_ceil(1024),
        })
    }

    /// Execute a synchronous export on the caller's blocking worker with a fresh store.
    fn call<R>(
        &self,
        input: &PostingEvent<'_>,
        invoke: impl FnOnce(
            &bindings::DocPostingHook,
            &mut Store<HostStoreState>,
            &wit::DocEvent,
        ) -> wasmtime::Result<Result<R, wit::PostingError>>,
    ) -> Result<(R, u64, u64), HookFailure> {
        let class = WorkloadClass::MicroHook;
        let mut store = create_sandboxed_store(
            self.runtime.hook_engine(),
            class,
            input.org.to_string(),
            0,
            [0; 32],
            Arc::clone(&input.kill_state),
        )
        .map_err(|e| {
            HookFailure::Host(Box::new(ProblemDetails::from_code(
                "aifina.wasm.executor_unavailable",
                e.to_string(),
            )))
        })?;
        let started = Instant::now();
        let deadline = started + Duration::from_millis(class.epoch_deadline_ticks());
        store.data_mut().wall_deadline = Some(deadline);
        store.set_epoch_deadline(1);
        let map_error = |err: wasmtime::Error, store: &Store<HostStoreState>, budget| {
            let problem = map_trap_to_rfc9457(
                &err,
                store,
                budget,
                self.size_kib,
                started.elapsed(),
                input.extension.as_str(),
                input.document.as_str(),
            );
            if err.downcast_ref::<Trap>() == Some(&Trap::Interrupt) && problem.retryable {
                HookFailure::Epoch
            } else {
                HookFailure::Host(Box::new(
                    ProblemDetails::from_code(problem.code, problem.detail)
                        .with_status(problem.status)
                        .with_retryable(problem.retryable)
                        .with_hint(problem.hint),
                ))
            }
        };
        let guest = self
            .guest
            .instantiate(&mut store)
            .map_err(|e| map_error(e, &store, INIT_FUEL_BUDGET))?;
        let event = wit::DocEvent {
            doc_id: input.document.to_string(),
            total: wit::Money {
                minor: input.total.minor,
                currency: input.total.currency.to_string(),
            },
        };
        let budget = class.fuel_budget();
        store
            .set_fuel(budget)
            .map_err(|e| map_error(e, &store, budget))?;
        let result =
            invoke(&guest, &mut store, &event).map_err(|e| map_error(e, &store, budget))?;
        if Instant::now() >= deadline {
            return Err(HookFailure::Epoch);
        }
        let remaining = store.get_fuel().map_err(|e| map_error(e, &store, budget))?;
        Ok((
            result.map_err(|e| HookFailure::Domain(e.hint))?,
            budget.saturating_sub(remaining),
            store.data().limiter.peak_kib(),
        ))
    }

    /// Check the document before staging base journal lines.
    pub fn before_post(&self, input: &PostingEvent<'_>) -> Result<(), HookFailure> {
        self.call(input, |guest, store, event| {
            guest.call_before_post(store, event)
        })
        .map(|_| ())
    }

    /// Collect typed additions to validate against the immutable base lines.
    pub fn on_post(&self, input: &PostingEvent<'_>) -> Result<PostingDelta, HookFailure> {
        self.on_post_profiled(input).map(|(delta, _, _)| delta)
    }
    /// Execute on-post and report the consumed Wasmtime fuel and peak linear memory in KiB.
    pub fn on_post_profiled(
        &self,
        input: &PostingEvent<'_>,
    ) -> Result<(PostingDelta, u64, u64), HookFailure> {
        let (delta, fuel, memory) = self.call(input, |guest, store, event| {
            guest.call_on_post(store, event)
        })?;
        let money = |v: wit::Money| {
            CurrencyCode::parse(&v.currency)
                .and_then(|c| Money::new(v.minor, c))
                .map_err(|e| HookFailure::Domain(e.to_string()))
        };
        let mut lines = Vec::with_capacity(delta.lines.len());
        for line in delta.lines {
            lines.push(PostingLine {
                line_id: PrefixedUlid::parse(&line.line_id)
                    .map_err(|e| HookFailure::Domain(e.to_string()))?,
                account_id: AccountId::parse(&line.account_id)
                    .map_err(|e| HookFailure::Domain(e.to_string()))?
                    .into(),
                debit: money(line.debit)?,
                credit: money(line.credit)?,
            });
        }
        Ok((PostingDelta { lines }, fuel, memory))
    }
}

#[cfg(test)]
use aifina_testkit::posting_guest;

#[cfg(test)]
mod budgets;

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::canonicalize_jcs_bytes;
    use wasm_encoder as enc;
    const TOTAL: i64 = 9_007_199_254_740_993;
    #[test]
    fn posting_hook_wit_and_import_guard() -> Result<(), Box<dyn std::error::Error>> {
        let runtime =
            WasmHostRuntime::new(aifina_wasm_host::DeploymentProfile::OfficeDesktop4GiB, true)?;
        let sandbox = PostingSandbox::prepare(&runtime, &posting_guest::guest(TOTAL, "USD")?)?;
        let doc = DocumentId::from_parts(1, 0, 1);
        let total = WireMoney::new(TOTAL, CurrencyCode::USD);
        assert_eq!(
            canonicalize_jcs_bytes(&total)?,
            br#"{"currency":"USD","minor":"9007199254740993"}"#
        );
        let mut event = PostingEvent {
            extension: &ExtensionId::from_parts(1, 0, 2),
            org: &OrgId::from_parts(1, 0, 3),
            document: &doc,
            total,
            kill_state: Arc::new(AtomicU8::new(0)),
        };
        for name in [
            "wasi:clocks/wall-clock@0.2.0",
            "wasi:random/random@0.2.0",
            "wasi:filesystem/types@0.2.0",
            "wasi:sockets/network@0.2.0",
            "wasi:cli/environment@0.2.0",
        ] {
            let mut types = enc::ComponentTypeSection::new();
            types.instance(&enc::InstanceType::new());
            let mut imports = enc::ComponentImportSection::new();
            imports.import(name, enc::ComponentTypeRef::Instance(0));
            let mut component = enc::Component::new();
            component.section(&types).section(&imports);
            let err = PostingSandbox::prepare(&runtime, &component.finish())
                .err()
                .ok_or("forbidden import accepted")?;
            assert!(
                matches!(err.downcast_ref::<PolicyViolation>(),Some(PolicyViolation::ForbiddenImport {import_name}) if import_name==name)
            );
            sandbox.before_post(&event).map_err(HookFailure::problem)?;
        }
        sandbox.before_post(&event).map_err(HookFailure::problem)?;
        let delta = sandbox.on_post(&event).map_err(HookFailure::problem)?;
        delta.validate(&[]).map_err(HookFailure::problem)?;
        assert_eq!(delta.lines.len(), 2);
        assert_eq!(delta.lines[0].debit, Money::new(17, CurrencyCode::USD)?);
        assert_eq!(delta.lines[1].credit, Money::new(17, CurrencyCode::USD)?);
        event.total.minor -= 1;
        let problem = sandbox
            .before_post(&event)
            .err()
            .ok_or("imprecise total accepted")?
            .problem();
        assert_eq!(
            (problem.status, problem.hint.as_deref()),
            (422, Some(doc.as_str()))
        );
        Ok(())
    }
}
