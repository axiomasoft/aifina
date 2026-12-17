//! Deadline interrupts versus a HardRevoked kill on the tax-pack guest entries.
use super::{TaxPackHost, map_guest_error};
use aifina_wasm_host::{
    DeploymentProfile, HostStoreState, PluginRuntimeState, WasmHostRuntime, WorkloadClass,
    create_sandboxed_store,
};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use wasm_encoder::{
    BlockType, CodeSection, ConstExpr, EntityType, ExportKind, ExportSection, Function,
    FunctionSection, GlobalSection, GlobalType, ImportSection, Instruction, MemorySection,
    MemoryType, Module, TypeSection, ValType,
};
use wasmtime::{Store, component::Component};

const ORG: &str = "org_01J00000000000000000000001";
const STREAM: &str = "aifina:tax/streaming@1.0.0";

fn instr(ops: &[Instruction<'_>]) -> Function {
    let mut f = Function::new([]);
    for op in ops {
        f.instruction(op);
    }
    f
}

fn spin() -> Function {
    // A bare branch can exhaust the instruction budget before the timer ticks.
    // Keep the divisor data-dependent and nonzero. This exercises the real
    // epoch callback without changing either production budget.
    instr(&[
        Instruction::Loop(BlockType::Empty),
        Instruction::I64Const(i64::MAX),
        Instruction::GlobalGet(0),
        Instruction::I64ExtendI32U,
        Instruction::I64Const(1),
        Instruction::I64Or,
        Instruction::I64DivU,
        Instruction::I32WrapI64,
        Instruction::GlobalSet(0),
        Instruction::Br(0),
        Instruction::End,
        Instruction::I32Const(0),
        Instruction::End,
    ])
}

fn ret0() -> Function {
    instr(&[Instruction::I32Const(0), Instruction::End])
}

fn realloc() -> Function {
    let mut f = Function::new([(1, ValType::I32)]);
    for op in [
        Instruction::GlobalGet(0),
        Instruction::LocalGet(2),
        Instruction::I32Add,
        Instruction::I32Const(1),
        Instruction::I32Sub,
        Instruction::LocalGet(2),
        Instruction::I32Const(1),
        Instruction::I32Sub,
        Instruction::I32Const(-1),
        Instruction::I32Xor,
        Instruction::I32And,
        Instruction::LocalTee(4),
        Instruction::LocalGet(3),
        Instruction::I32Add,
        Instruction::GlobalSet(0),
        Instruction::LocalGet(4),
        Instruction::End,
    ] {
        f.instruction(&op);
    }
    f
}

/// Core module whose period, filing, and stream-constructor exports never return.
fn spinning_core() -> Vec<u8> {
    let mut types = TypeSection::new();
    types.ty().function([ValType::I32], [ValType::I32]);
    types.ty().function([ValType::I32; 4], [ValType::I32]);
    types.ty().function([ValType::I32; 10], [ValType::I32]);
    types.ty().function([ValType::I32; 5], [ValType::I32]);
    types.ty().function([ValType::I32], []);
    let mut imports = ImportSection::new();
    imports.import(
        &format!("[export]{STREAM}"),
        "[resource-new]stream-compiler",
        EntityType::Function(0),
    );
    let mut funcs = FunctionSection::new();
    for ty in [1_u32, 1, 2, 2, 3, 0, 4] {
        funcs.function(ty);
    }
    let mut mem = MemorySection::new();
    mem.memory(MemoryType {
        minimum: 4,
        maximum: Some(4),
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    let mut globals = GlobalSection::new();
    globals.global(
        GlobalType {
            val_type: ValType::I32,
            mutable: true,
            shared: false,
        },
        &ConstExpr::i32_const(1024),
    );
    let constructor = format!("{STREAM}#[constructor]stream-compiler");
    let push = format!("{STREAM}#[method]stream-compiler.push-chunk");
    let finish = format!("{STREAM}#[method]stream-compiler.finish");
    let dtor = format!("{STREAM}#[dtor]stream-compiler");
    let mut exports = ExportSection::new();
    exports.export("memory", ExportKind::Memory, 0);
    for (name, idx) in [
        ("cabi_realloc", 1_u32),
        ("run-period-procedure", 2),
        ("compile-return", 3),
        (constructor.as_str(), 4),
        (push.as_str(), 5),
        (finish.as_str(), 6),
        (dtor.as_str(), 7),
    ] {
        exports.export(name, ExportKind::Func, idx);
    }
    let mut code = CodeSection::new();
    code.function(&realloc())
        .function(&spin())
        .function(&spin())
        .function(&spin())
        .function(&ret0())
        .function(&ret0())
        .function(&instr(&[Instruction::End]));
    let mut module = Module::new();
    module
        .section(&types)
        .section(&imports)
        .section(&funcs)
        .section(&mem)
        .section(&globals)
        .section(&exports)
        .section(&code);
    module.finish()
}

fn spinning_component() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut core = spinning_core();
    let mut resolve = wit_parser::Resolve::default();
    let pkg = resolve.push_source(
        "aifina-tax.wit",
        include_str!("../../../../contracts/wit/aifina-tax.wit"),
    )?;
    let world = resolve.select_world(&[pkg], Some("country-tax-pack"))?;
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

fn spinning_host(
    kill: Arc<AtomicU8>,
) -> Result<(WasmHostRuntime, TaxPackHost), Box<dyn std::error::Error>> {
    let runtime = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)?;
    let component = Component::new(runtime.batch_engine(), &spinning_component()?)?;
    let host = TaxPackHost::from_component(&runtime, &component, ORG, 1_000, [0; 32], kill)?;
    Ok((runtime, host))
}

fn must_err<T>(
    result: Result<T, aifina_core::ProblemDetails>,
) -> Result<aifina_core::ProblemDetails, Box<dyn std::error::Error>> {
    result
        .err()
        .ok_or_else(|| wasmtime::Error::msg("guest must trap").into())
}

fn assert_deadline(err: &aifina_core::ProblemDetails) {
    assert_eq!(
        (err.status, err.code.as_str(), err.retryable, err.same_key),
        (503, "INFRA_RETRYABLE", true, true),
        "{}",
        err.detail
    );
}

fn assert_revoked(err: &aifina_core::ProblemDetails) {
    assert_eq!(err.code, "aifina.plugin.incompatible_or_parked");
    assert_eq!(err.status, 503);
    assert!(!err.retryable);
    assert!(!err.same_key);
    assert_ne!(err.code, "INFRA_RETRYABLE");
}

#[test]
fn run_period_procedure_jcs_deadline_is_infra_retryable() -> Result<(), Box<dyn std::error::Error>>
{
    let kill = Arc::new(AtomicU8::new(PluginRuntimeState::Active as u8));
    let (_runtime, mut host) = spinning_host(kill)?;
    let err = must_err(host.run_period_procedure_jcs("spin", "[]"))?;
    assert_deadline(&err);
    Ok(())
}

#[test]
fn run_period_procedure_jcs_hard_revoked_is_not_retryable() -> Result<(), Box<dyn std::error::Error>>
{
    let kill = Arc::new(AtomicU8::new(PluginRuntimeState::Active as u8));
    let (_runtime, mut host) = spinning_host(Arc::clone(&kill))?;
    kill.store(PluginRuntimeState::HardRevoked as u8, Ordering::Release);
    let err = must_err(host.run_period_procedure_jcs("spin", "[]"))?;
    assert_revoked(&err);
    Ok(())
}

#[test]
fn compile_filing_deadline_and_stream_are_infra_retryable() -> Result<(), Box<dyn std::error::Error>>
{
    let (_runtime, mut host) =
        spinning_host(Arc::new(AtomicU8::new(PluginRuntimeState::Active as u8)))?;
    let compact = must_err(host.compile_filing("general", "1", "2026-03", &[], "{}"))?;
    assert_deadline(&compact);
    // A deadline interrupt cannot re-enter the same instance.
    let (_runtime, mut host) =
        spinning_host(Arc::new(AtomicU8::new(PluginRuntimeState::Active as u8)))?;
    let rows = vec![1_i64; 2001];
    let batch = serde_json::to_string(&serde_json::json!({"input":{"rows": rows}}))?;
    let streamed = must_err(host.compile_filing("general", "1", "2026-03", &[], &batch))?;
    assert_deadline(&streamed);
    Ok(())
}

#[test]
fn guest_trap_mapper_splits_interrupt_and_keeps_other_traps()
-> Result<(), Box<dyn std::error::Error>> {
    let runtime = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)?;
    let kill = Arc::new(AtomicU8::new(PluginRuntimeState::Active as u8));
    let store = sandboxed(&runtime, Arc::clone(&kill))?;
    let deadline = map_guest_error(wasmtime::Error::from(wasmtime::Trap::Interrupt), &store);
    assert_deadline(&deadline);
    kill.store(PluginRuntimeState::Draining as u8, Ordering::Release);
    let draining = map_guest_error(wasmtime::Error::from(wasmtime::Trap::Interrupt), &store);
    assert_deadline(&draining);
    kill.store(PluginRuntimeState::HardRevoked as u8, Ordering::Release);
    let revoked = map_guest_error(wasmtime::Error::from(wasmtime::Trap::Interrupt), &store);
    assert_revoked(&revoked);
    let fuel = map_guest_error(wasmtime::Error::from(wasmtime::Trap::OutOfFuel), &store);
    assert_eq!(
        (fuel.status, fuel.code.as_str(), fuel.retryable),
        (422, "aifina.tax.component_failed", false)
    );
    let guest = map_guest_error(wasmtime::Error::msg("pack rejected the batch"), &store);
    assert_eq!(guest.code, "aifina.tax.component_failed");
    assert_eq!(guest.status, 422);
    assert!(!guest.retryable);
    Ok(())
}

fn sandboxed(
    runtime: &WasmHostRuntime,
    kill: Arc<AtomicU8>,
) -> Result<Store<HostStoreState>, Box<dyn std::error::Error>> {
    Ok(create_sandboxed_store(
        runtime.batch_engine(),
        WorkloadClass::BatchPack,
        ORG.to_owned(),
        1_000,
        [0; 32],
        kill,
    )?)
}
