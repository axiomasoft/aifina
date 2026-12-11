//! Material #24 `spawn_blocking`, fuel/LICM linearity, epoch/kill-switch, and dual-engine
//! isolation tests (`aifina-wasm-host`, Wasmtime `=51.0.1`).

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use aifina_wasm_host::{
    DeploymentProfile, HOOK_FUEL_BUDGET, PluginRuntimeState, WasmHostRuntime, WorkloadClass,
    create_sandboxed_store, run_preinstantiated_blocking, validate_wasm_policy,
};
use wasm_encoder::{
    BlockType, CodeSection, ComponentBuilder, ComponentExportKind, ComponentValType, ExportKind,
    ExportSection, Function, FunctionSection, Instruction, MemorySection, MemoryType, Module,
    PrimitiveValType, TypeSection, ValType,
};
use wasmtime::component::Component;

/// Builds a WASI 0.2 Component exporting:
/// - `spin(n: u32) -> u32`: runs `n` integer iterations (when `n == 0`, spins forever)
fn build_loop_component() -> Vec<u8> {
    let mut core = Module::new();
    let mut types = TypeSection::new();
    types.ty().function([ValType::I32], [ValType::I32]);
    core.section(&types);
    let mut funcs = FunctionSection::new();
    funcs.function(0);
    core.section(&funcs);
    let mut mems = MemorySection::new();
    mems.memory(MemoryType {
        minimum: 1,
        maximum: Some(8),
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    core.section(&mems);
    let mut exports = ExportSection::new();
    exports.export("spin", ExportKind::Func, 0);
    exports.export("memory", ExportKind::Memory, 0);
    core.section(&exports);

    // local 0 = n (param), local 1 = acc, local 2 = i
    let mut code = CodeSection::new();
    let mut f = Function::new([(2, ValType::I32)]);
    f.instruction(&Instruction::Loop(BlockType::Empty));
    // acc = acc + 1
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(1));
    // if n == 0 -> unconditional branch back to loop (infinite loop!)
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(0));
    // i = i + 1; if i < n -> br 0
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(2));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::BrIf(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::End);
    code.function(&f);
    core.section(&code);

    let mut comp = ComponentBuilder::default();
    let mod_idx = comp.core_module(&core);
    let inst_idx = comp.core_instantiate(mod_idx, []);
    let func_idx = comp.core_alias_export(inst_idx, "spin", ExportKind::Func);
    let (ct_idx, mut func_ty) = comp.type_function();
    func_ty
        .params([("n", ComponentValType::Primitive(PrimitiveValType::U32))])
        .result(Some(ComponentValType::Primitive(PrimitiveValType::U32)));
    let lifted = comp.lift_func(func_idx, ct_idx, []);
    comp.export("spin", ComponentExportKind::Func, lifted, None);
    comp.finish()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn t08_fuel_linearity_and_infinite_loop_exhaustion_maps_to_rfc9457() -> Result<(), String> {
    let rt = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)
        .map_err(|e| e.to_string())?;
    let comp_bytes = build_loop_component();
    validate_wasm_policy(&comp_bytes, 1024 * 1024, true).map_err(|e| e.to_string())?;
    let comp = Component::new(rt.hook_engine(), &comp_bytes).map_err(|e| e.to_string())?;
    let linker = rt
        .build_strict_linker(WorkloadClass::MicroHook)
        .map_err(|e| e.to_string())?;
    let pre = Arc::new(linker.instantiate_pre(&comp).map_err(|e| e.to_string())?);
    let kill = Arc::new(AtomicU8::new(PluginRuntimeState::Active as u8));

    // 1. Bounded loop fuel linearity: spin(10_000) consumes strictly more fuel than spin(1_000).
    let store_1k = create_sandboxed_store(
        rt.hook_engine(),
        WorkloadClass::MicroHook,
        "org_01J00000000000000000000001".to_owned(),
        1_775_000_000_000,
        [1u8; 32],
        Arc::clone(&kill),
    )
    .map_err(|e| e.to_string())?;
    let (res_1k, prof_1k) = run_preinstantiated_blocking(
        Arc::clone(&pre),
        store_1k,
        WorkloadClass::MicroHook,
        "ext_loop".to_owned(),
        "doc_1".to_owned(),
        1,
        |inst, st| {
            let f = inst.get_typed_func::<(u32,), (u32,)>(&mut *st, "spin")?;
            let (out,) = f.call(&mut *st, (1_000,))?;
            Ok(out)
        },
    )
    .await
    .map_err(|e| e.detail)?;
    assert_eq!(res_1k, 1_000);
    assert!(prof_1k.instruction_count_exact);

    let store_10k = create_sandboxed_store(
        rt.hook_engine(),
        WorkloadClass::MicroHook,
        "org_01J00000000000000000000001".to_owned(),
        1_775_000_000_000,
        [1u8; 32],
        Arc::clone(&kill),
    )
    .map_err(|e| e.to_string())?;
    let (res_10k, prof_10k) = run_preinstantiated_blocking(
        Arc::clone(&pre),
        store_10k,
        WorkloadClass::MicroHook,
        "ext_loop".to_owned(),
        "doc_2".to_owned(),
        1,
        |inst, st| {
            let f = inst.get_typed_func::<(u32,), (u32,)>(&mut *st, "spin")?;
            let (out,) = f.call(&mut *st, (10_000,))?;
            Ok(out)
        },
    )
    .await
    .map_err(|e| e.detail)?;
    assert_eq!(res_10k, 10_000);
    assert!(
        prof_10k.instruction_count > prof_1k.instruction_count * 5,
        "fuel must scale linearly with loop iterations ({} vs {})",
        prof_10k.instruction_count,
        prof_1k.instruction_count
    );

    // 2. Infinite loop (n = 0) MUST trap with deterministic fuel exhaustion OR epoch timeout!
    let store_inf = create_sandboxed_store(
        rt.hook_engine(),
        WorkloadClass::MicroHook,
        "org_01J00000000000000000000001".to_owned(),
        1_775_000_000_000,
        [1u8; 32],
        kill,
    )
    .map_err(|e| e.to_string())?;
    let err_inf = run_preinstantiated_blocking(
        pre,
        store_inf,
        WorkloadClass::MicroHook,
        "ext_loop".to_owned(),
        "doc_inf".to_owned(),
        1,
        |inst, st| {
            let f = inst.get_typed_func::<(u32,), (u32,)>(&mut *st, "spin")?;
            let (out,) = f.call(&mut *st, (0,))?;
            Ok(out)
        },
    )
    .await
    .err()
    .ok_or_else(|| "infinite loop must trap".to_owned())?;
    assert!(
        err_inf.code == "aifina.wasm.out_of_fuel" || err_inf.code == "aifina.wasm.epoch_timeout",
        "expected out_of_fuel or epoch_timeout, got {}",
        err_inf.code
    );
    if err_inf.code == "aifina.wasm.out_of_fuel" {
        assert_eq!(err_inf.status, 422);
        assert!(err_inf.profile.instruction_count >= HOOK_FUEL_BUDGET / 2);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn t09_queue_delay_no_false_epoch_timeout_hard_revoke_and_dual_engine_release()
-> Result<(), String> {
    let rt = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)
        .map_err(|e| e.to_string())?;
    let comp_bytes = build_loop_component();
    let hook_comp = Component::new(rt.hook_engine(), &comp_bytes).map_err(|e| e.to_string())?;
    let hook_linker = rt
        .build_strict_linker(WorkloadClass::MicroHook)
        .map_err(|e| e.to_string())?;
    let hook_pre = Arc::new(
        hook_linker
            .instantiate_pre(&hook_comp)
            .map_err(|e| e.to_string())?,
    );

    // 1. Create store, wait 45ms (> 15ms HookEngine wall_deadline!) BEFORE spawn_blocking.
    // Because wall_deadline is armed strictly INSIDE spawn_blocking, this MUST NOT false-timeout!
    let kill = Arc::new(AtomicU8::new(PluginRuntimeState::Active as u8));
    let delayed_store = create_sandboxed_store(
        rt.hook_engine(),
        WorkloadClass::MicroHook,
        "org_01J00000000000000000000001".to_owned(),
        1_775_000_000_000,
        [2u8; 32],
        Arc::clone(&kill),
    )
    .map_err(|e| e.to_string())?;
    tokio::time::sleep(Duration::from_millis(45)).await;

    let (ok_val, _prof) = run_preinstantiated_blocking(
        Arc::clone(&hook_pre),
        delayed_store,
        WorkloadClass::MicroHook,
        "ext_delay".to_owned(),
        "doc_delay".to_owned(),
        1,
        |inst, st| {
            let f = inst.get_typed_func::<(u32,), (u32,)>(&mut *st, "spin")?;
            let (out,) = f.call(&mut *st, (500,))?;
            Ok(out)
        },
    )
    .await
    .map_err(|e| format!("queue delay caused false epoch timeout: {}", e.detail))?;
    assert_eq!(ok_val, 500);

    // 2. HardRevoked kill-switch immediately interrupts execution via 1ms epoch callback!
    let revoked_kill = Arc::new(AtomicU8::new(PluginRuntimeState::HardRevoked as u8));
    let batch_comp = Component::new(rt.batch_engine(), &comp_bytes).map_err(|e| e.to_string())?;
    let batch_linker = rt
        .build_strict_linker(WorkloadClass::BatchPack)
        .map_err(|e| e.to_string())?;
    let batch_pre = Arc::new(
        batch_linker
            .instantiate_pre(&batch_comp)
            .map_err(|e| e.to_string())?,
    );
    let revoked_store = create_sandboxed_store(
        rt.batch_engine(),
        WorkloadClass::BatchPack,
        "org_01J00000000000000000000001".to_owned(),
        1_775_000_000_000,
        [3u8; 32],
        Arc::clone(&revoked_kill),
    )
    .map_err(|e| e.to_string())?;
    revoked_kill.store(PluginRuntimeState::HardRevoked as u8, Ordering::Release);
    let err_revoked = run_preinstantiated_blocking(
        batch_pre,
        revoked_store,
        WorkloadClass::BatchPack,
        "ext_revoked".to_owned(),
        "doc_revoked".to_owned(),
        1,
        |inst, st| {
            let f = inst.get_typed_func::<(u32,), (u32,)>(&mut *st, "spin")?;
            let (out,) = f.call(&mut *st, (0,))?;
            Ok(out)
        },
    )
    .await
    .err()
    .ok_or_else(|| "HardRevoked plugin must be interrupted".to_owned())?;
    assert_eq!(err_revoked.code, "aifina.plugin.incompatible_or_parked");

    // 3. Release idle pooling memory cleanly across both engines.
    rt.release_idle_pool_memory();
    Ok(())
}
