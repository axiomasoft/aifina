//! Synchronous document hooks on the shared, epoch-ticked micro-hook engine.
use crate::{
    HostStoreState, INIT_FUEL_BUDGET, MAX_HOOK_WASM_BYTES, PolicyViolation, WasmHostRuntime,
    WorkloadClass, create_sandboxed_store, map_trap_to_rfc9457, validate_wasm_policy,
};
use aifina_core::{
    AccountId, CurrencyCode, DocumentId, ExtensionId, Money, OrgId, PrefixedUlid, ProblemDetails,
    WireMoney,
};
use aifina_studio::hooks::lifecycle_runner::{HookFailure, PostingDelta, PostingLine};
use std::{
    sync::{Arc, atomic::AtomicU8},
    time::{Duration, Instant},
};
use wasmparser::{Parser, Payload};
use wasmtime::{Store, Trap, component::Component};

mod bindings {
    wasmtime::component::bindgen!({
        path: "../../../../contracts/wit/aifina-docs.wit",
        world: "doc-posting-hook",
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
                    check(i.map_err(invalid)?.name.0)?;
                }
            }
            Payload::ImportSection(imports) => {
                for i in imports {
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
        validate_imports(bytes)?;
        let component = Component::from_binary(runtime.hook_engine(), bytes)?;
        let linker = runtime.build_strict_linker(WorkloadClass::MicroHook)?;
        let guest = bindings::DocPostingHookPre::new(linker.instantiate_pre(&component)?)?;
        Ok(Self {
            runtime,
            guest,
            size_kib: (bytes.len() as u64).div_ceil(1024),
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
    ) -> Result<R, HookFailure> {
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
        result.map_err(|e| HookFailure::Domain(e.hint))
    }

    /// Check the document before staging base journal lines.
    pub fn before_post(&self, input: &PostingEvent<'_>) -> Result<(), HookFailure> {
        self.call(input, |guest, store, event| {
            guest.call_before_post(store, event)
        })
    }

    /// Collect typed additions to validate against the immutable base lines.
    pub fn on_post(&self, input: &PostingEvent<'_>) -> Result<PostingDelta, HookFailure> {
        let delta = self.call(input, |guest, store, event| {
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
                    .map_err(|e| HookFailure::Domain(e.to_string()))?,
                debit: money(line.debit)?,
                credit: money(line.credit)?,
            });
        }
        Ok(PostingDelta { lines })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::canonicalize_jcs_bytes;
    use enc::{
        Instruction::*,
        ValType::{I32, I64},
    };
    use wasm_encoder as enc;

    const TOTAL: i64 = 9_007_199_254_740_993;

    // Canonical ABI guest: before-post checks the exact full-width total. On
    // mismatch it returns the document id as its hint. On-post returns two lines.
    fn guest() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut module = enc::Module::new();
        let mut types = enc::TypeSection::new();
        types.ty().function([I32, I32, I64, I32, I32], [I32]);
        types.ty().function([I32; 4], [I32]);
        module.section(&types);
        let mut funcs = enc::FunctionSection::new();
        module.section(funcs.function(0).function(0).function(1));
        let mut memories = enc::MemorySection::new();
        module.section(memories.memory(enc::MemoryType {
            minimum: 1,
            maximum: Some(1),
            memory64: false,
            shared: false,
            page_size_log2: None,
        }));
        let mut exports = enc::ExportSection::new();
        exports.export("memory", enc::ExportKind::Memory, 0);
        for (i, name) in ["before-post", "on-post", "cabi_realloc"]
            .into_iter()
            .enumerate()
        {
            exports.export(name, enc::ExportKind::Func, i as u32);
        }
        module.section(&exports);
        let slot = |offset| enc::MemArg {
            offset,
            align: 2,
            memory_index: 0,
        };
        let function = |ops: &[enc::Instruction<'_>]| {
            let mut f = enc::Function::new([]);
            for op in ops {
                f.instruction(op);
            }
            f
        };
        let mut code = enc::CodeSection::new();
        code.function(&function(&[
            I32Const(0),
            LocalGet(2),
            I64Const(TOTAL),
            I64Ne,
            I32Store(slot(0)),
            I32Const(0),
            LocalGet(0),
            I32Store(slot(4)),
            I32Const(0),
            LocalGet(1),
            I32Store(slot(8)),
            I32Const(0),
            End,
        ]));
        code.function(&function(&[I32Const(16), End]));
        // These are the only two input strings. Use disjoint slots for their lengths.
        code.function(&function(&[
            I32Const(512),
            I32Const(576),
            LocalGet(3),
            I32Const(3),
            I32Eq,
            Select,
            End,
        ]));
        module.section(&code);
        let mut data = enc::DataSection::new();
        // ok(result) at 16 -> list(ptr=32,len=2). Each posting-line occupies 48 bytes.
        let mut records = vec![0_u8; 128];
        records[20..24].copy_from_slice(&32_u32.to_le_bytes());
        records[24..28].copy_from_slice(&2_u32.to_le_bytes());
        for (index, (debit, credit)) in [(17_i64, 0_i64), (0, 17)].into_iter().enumerate() {
            let start = 32 + index * 48;
            let name = PrefixedUlid::from_parts("jln", 0, 0, index as u64)?;
            let account = AccountId::from_parts(0, 0, index as u64);
            for (field, offset, s) in [
                (0, 160 + index * 64, name.as_str()),
                (8, 192 + index * 64, account.as_str()),
                (24, 320, "USD"),
                (40, 320, "USD"),
            ] {
                data.active(0, &enc::ConstExpr::i32_const(offset as i32), s.bytes());
                let p = start + field;
                records[p..p + 4].copy_from_slice(&(offset as u32).to_le_bytes());
                records[p + 4..p + 8].copy_from_slice(&(s.len() as u32).to_le_bytes());
            }
            records[start + 16..start + 24].copy_from_slice(&debit.to_le_bytes());
            records[start + 32..start + 40].copy_from_slice(&credit.to_le_bytes());
        }
        data.active(0, &enc::ConstExpr::i32_const(0), records);
        module.section(&data);
        let mut core = module.finish();
        let mut resolve = wit_parser::Resolve::default();
        let pkg = resolve.push_source(
            "aifina-docs.wit",
            include_str!("../../../../../contracts/wit/aifina-docs.wit"),
        )?;
        let world = resolve.select_world(&[pkg], Some("doc-posting-hook"))?;
        wit_component::embed_component_metadata(
            &mut core,
            &resolve,
            world,
            wit_component::StringEncoding::UTF8,
            false,
        )?;
        Ok(wit_component::ComponentEncoder::default()
            .module(&core)?
            .validate(true)
            .encode()?)
    }

    #[test]
    fn posting_hook_wit_and_import_guard() -> Result<(), Box<dyn std::error::Error>> {
        let runtime = WasmHostRuntime::new(crate::DeploymentProfile::OfficeDesktop4GiB, true)?;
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
        }
        let sandbox = PostingSandbox::prepare(&runtime, &guest()?)?;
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
        sandbox.before_post(&event).map_err(HookFailure::problem)?;
        let delta = sandbox.on_post(&event).map_err(HookFailure::problem)?;
        delta.validate(&[]).map_err(HookFailure::problem)?;
        assert_eq!(delta.lines.len(), 2);
        assert_eq!(delta.lines[0].debit, Money::new(17, CurrencyCode::USD)?);
        assert_eq!(delta.lines[1].credit, delta.lines[0].debit);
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
