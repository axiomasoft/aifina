use super::*;

#[test]
fn t01_multiple_memories_rejected_by_policy_and_engine() -> Result<(), String> {
    let mut module = Module::new();
    let mut mems = MemorySection::new();
    mems.memory(MemoryType {
        minimum: 1,
        maximum: Some(2),
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    mems.memory(MemoryType {
        minimum: 1,
        maximum: Some(2),
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    module.section(&mems);
    let bytes = module.finish();

    let err = validate_wasm_policy(&bytes, 1024 * 1024, true)
        .err()
        .ok_or_else(|| "expected MultipleMemoriesForbidden".to_owned())?;
    assert!(matches!(
        err,
        PolicyViolation::MultipleMemoriesForbidden { count: 2 }
    ));

    // Engine itself also rejects multi-memory (wasm_multi_memory = false).
    let rt = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)
        .map_err(|e| e.to_string())?;
    assert!(WasmModule::new(rt.hook_engine(), &bytes).is_err());
    Ok(())
}

#[test]
fn t02_oom_rejected_beyond_16mib_hook_and_64mib_batch() -> Result<(), String> {
    // Core module with a `grow(pages: i32) -> i32` export.
    let mut module = Module::new();
    let mut types = TypeSection::new();
    types.ty().function([ValType::I32], [ValType::I32]);
    module.section(&types);
    let mut funcs = FunctionSection::new();
    funcs.function(0);
    module.section(&funcs);
    let mut mems = MemorySection::new();
    mems.memory(MemoryType {
        minimum: 1,
        maximum: None,
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    module.section(&mems);
    let mut exports = ExportSection::new();
    exports.export("grow", ExportKind::Func, 0);
    module.section(&exports);
    let mut code = CodeSection::new();
    let mut f = Function::new([]);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::MemoryGrow(0));
    f.instruction(&Instruction::End);
    code.function(&f);
    module.section(&code);
    let wasm = module.finish();

    let rt = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)
        .map_err(|e| e.to_string())?;
    let kill = Arc::new(AtomicU8::new(PluginRuntimeState::Active as u8));

    // HookEngine: 16 MiB cap (256 pages). Growing by 300 pages MUST return -1 and set memory_denied!
    let hook_mod = WasmModule::new(rt.hook_engine(), &wasm).map_err(|e| e.to_string())?;
    let mut hook_store: Store<_> = create_sandboxed_store(
        rt.hook_engine(),
        WorkloadClass::MicroHook,
        "org_01J00000000000000000000001".to_owned(),
        1_775_000_000_000,
        [7u8; 32],
        Arc::clone(&kill),
    )
    .map_err(|e| e.to_string())?;
    hook_store.set_epoch_deadline(10_000);
    let hook_inst =
        wasmtime::Instance::new(&mut hook_store, &hook_mod, &[]).map_err(|e| e.to_string())?;
    let grow_fn = hook_inst
        .get_typed_func::<i32, i32>(&mut hook_store, "grow")
        .map_err(|e| e.to_string())?;
    let res = grow_fn
        .call(&mut hook_store, 300)
        .map_err(|e| e.to_string())?;
    assert_eq!(res, -1, "growing beyond 16 MiB in HookEngine must fail");
    assert!(hook_store.data().limiter.oom_rejected);
    assert!(hook_store.data().limiter.peak_memory_bytes <= HOOK_MAX_MEMORY_BYTES);

    // BatchEngine: 64 MiB cap (1024 pages). Growing by 400 pages (~25 MiB) succeeds, +800 fails!
    let batch_mod = WasmModule::new(rt.batch_engine(), &wasm).map_err(|e| e.to_string())?;
    let mut batch_store = create_sandboxed_store(
        rt.batch_engine(),
        WorkloadClass::BatchPack,
        "org_01J00000000000000000000001".to_owned(),
        1_775_000_000_000,
        [7u8; 32],
        kill,
    )
    .map_err(|e| e.to_string())?;
    batch_store.set_epoch_deadline(10_000);
    let batch_inst =
        wasmtime::Instance::new(&mut batch_store, &batch_mod, &[]).map_err(|e| e.to_string())?;
    let bgrow = batch_inst
        .get_typed_func::<i32, i32>(&mut batch_store, "grow")
        .map_err(|e| e.to_string())?;
    let ok_prev = bgrow
        .call(&mut batch_store, 400)
        .map_err(|e| e.to_string())?;
    assert_eq!(
        ok_prev, 1,
        "25 MiB grow inside 64 MiB BatchEngine must succeed"
    );
    let over = bgrow
        .call(&mut batch_store, 800)
        .map_err(|e| e.to_string())?;
    assert_eq!(over, -1, "exceeding 64 MiB in BatchEngine must fail");
    assert!(batch_store.data().limiter.oom_rejected);
    assert!(batch_store.data().limiter.peak_memory_bytes <= BATCH_MAX_MEMORY_BYTES);
    Ok(())
}

#[test]
fn t03_zero_float_policy_rejects_f32_and_f64_opcodes() -> Result<(), String> {
    // 1. Float type in function signature -> FloatTypeForbidden
    let mut sig_mod = Module::new();
    let mut types = TypeSection::new();
    types.ty().function([], [ValType::F64]);
    sig_mod.section(&types);
    let mut funcs = FunctionSection::new();
    funcs.function(0);
    sig_mod.section(&funcs);
    let mut code = CodeSection::new();
    let mut f = Function::new([]);
    f.instruction(&Instruction::F64Const(0.0_f64));
    f.instruction(&Instruction::End);
    code.function(&f);
    sig_mod.section(&code);
    let sig_err = validate_wasm_policy(&sig_mod.finish(), 1024 * 1024, true)
        .err()
        .ok_or_else(|| "f64 return type must be rejected by Zero-Float scanner".to_owned())?;
    assert!(matches!(
        sig_err,
        PolicyViolation::FloatTypeForbidden { .. }
    ));

    // 2. Integer-only signature with hidden f64 opcode in body -> FloatOpcodeForbidden
    let mut op_mod = Module::new();
    let mut types2 = TypeSection::new();
    types2.ty().function([], []);
    op_mod.section(&types2);
    let mut funcs2 = FunctionSection::new();
    funcs2.function(0);
    op_mod.section(&funcs2);
    let mut code2 = CodeSection::new();
    let mut f2 = Function::new([]);
    f2.instruction(&Instruction::F64Const(0.0_f64));
    f2.instruction(&Instruction::Drop);
    f2.instruction(&Instruction::End);
    code2.function(&f2);
    op_mod.section(&code2);
    let op_err = validate_wasm_policy(&op_mod.finish(), 1024 * 1024, true)
        .err()
        .ok_or_else(|| "f64 opcode in body must be rejected by Zero-Float scanner".to_owned())?;
    assert!(matches!(
        op_err,
        PolicyViolation::FloatOpcodeForbidden { .. }
    ));

    // 3. Major 7: Core module importing an `f32` or `f64` global MUST be rejected BEFORE AOT!
    for (val_type, expected_ty) in [(ValType::F32, "F32"), (ValType::F64, "F64")] {
        let mut imp_mod = Module::new();
        let mut imps = wasm_encoder::ImportSection::new();
        imps.import(
            "env",
            "g_float",
            EntityType::Global(wasm_encoder::GlobalType {
                val_type,
                mutable: false,
                shared: false,
            }),
        );
        imp_mod.section(&imps);
        let imp_err = validate_wasm_policy(&imp_mod.finish(), 1024 * 1024, true)
            .err()
            .ok_or_else(|| format!("imported {expected_ty} global must be rejected"))?;
        assert_eq!(
            imp_err,
            PolicyViolation::FloatTypeForbidden { ty: expected_ty }
        );
    }

    // 4. Core module importing 1 memory + declaring 1 local memory -> MultipleMemoriesForbidden!
    let mut mem_imp_mod = Module::new();
    let mut mem_imps = wasm_encoder::ImportSection::new();
    mem_imps.import(
        "env",
        "mem",
        EntityType::Memory(MemoryType {
            minimum: 1,
            maximum: Some(2),
            memory64: false,
            shared: false,
            page_size_log2: None,
        }),
    );
    mem_imp_mod.section(&mem_imps);
    let mut local_mems = MemorySection::new();
    local_mems.memory(MemoryType {
        minimum: 1,
        maximum: Some(2),
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    mem_imp_mod.section(&local_mems);
    let mem_err = validate_wasm_policy(&mem_imp_mod.finish(), 1024 * 1024, true)
        .err()
        .ok_or_else(|| "imported + local memory (total 2) must be rejected".to_owned())?;
    assert!(matches!(
        mem_err,
        PolicyViolation::MultipleMemoriesForbidden { count: 2 }
    ));

    // 5. Component declaring Float32 function type MUST also be rejected by zero-float scanner!
    let mut comp = ComponentBuilder::default();
    let (_ct_idx, mut fty) = comp.type_function();
    fty.params([(
        "x",
        wasm_encoder::ComponentValType::Primitive(wasm_encoder::PrimitiveValType::F32),
    )])
    .result(None);
    let comp_err = validate_wasm_policy(&comp.finish(), 1024 * 1024, true)
        .err()
        .ok_or_else(|| "component with Float32 param must be rejected".to_owned())?;
    assert_eq!(comp_err, PolicyViolation::FloatTypeForbidden { ty: "F32" });

    // 6. R3 Major 7: Component `CoreTypeSection` declaring core function type with `f32`/`f64`
    //    parameter or result MUST be rejected by zero-float scanner!
    for (params, results, expected_ty) in [
        (vec![ValType::F32], vec![], "F32"),
        (vec![], vec![ValType::F64], "F64"),
    ] {
        let mut core_ty_comp = ComponentBuilder::default();
        let (_idx, enc) = core_ty_comp.core_type();
        enc.core().function(params, results);
        let core_ty_err = validate_wasm_policy(&core_ty_comp.finish(), 1024 * 1024, true)
            .err()
            .ok_or_else(|| {
                format!("component core func type with {expected_ty} must be rejected")
            })?;
        assert_eq!(
            core_ty_err,
            PolicyViolation::FloatTypeForbidden { ty: expected_ty }
        );
    }

    // 7. R3 Major 7b: Component `CoreTypeSection` module type containing an `f64` function type
    //    or `f32` imported global MUST also be rejected!
    {
        let mut mod_ty_comp = ComponentBuilder::default();
        let mut mtype = wasm_encoder::ModuleType::new();
        mtype.ty().function([ValType::F64], []);
        let (_idx, enc) = mod_ty_comp.core_type();
        enc.module(&mtype);
        let mod_ty_err = validate_wasm_policy(&mod_ty_comp.finish(), 1024 * 1024, true)
            .err()
            .ok_or_else(|| {
                "component core module type with f64 func must be rejected".to_owned()
            })?;
        assert_eq!(
            mod_ty_err,
            PolicyViolation::FloatTypeForbidden { ty: "F64" }
        );
    }
    {
        let mut mod_global_comp = ComponentBuilder::default();
        let mut mtype = wasm_encoder::ModuleType::new();
        mtype.import(
            "env",
            "g_f32",
            EntityType::Global(wasm_encoder::GlobalType {
                val_type: ValType::F32,
                mutable: false,
                shared: false,
            }),
        );
        let (_idx, enc) = mod_global_comp.core_type();
        enc.module(&mtype);
        let mod_g_err = validate_wasm_policy(&mod_global_comp.finish(), 1024 * 1024, true)
            .err()
            .ok_or_else(|| {
                "component core module type with imported f32 global must be rejected".to_owned()
            })?;
        assert_eq!(mod_g_err, PolicyViolation::FloatTypeForbidden { ty: "F32" });
    }
    // 8. R3 Major 7c: Nested core type inside a Component Instance type with `f32` param rejected!
    {
        let mut inst_comp = ComponentBuilder::default();
        let mut inst_ty = wasm_encoder::InstanceType::new();
        inst_ty.core_type().core().function([ValType::F32], []);
        let (_idx, enc) = inst_comp.ty();
        enc.instance(&inst_ty);
        let inst_err = validate_wasm_policy(&inst_comp.finish(), 1024 * 1024, true)
            .err()
            .ok_or_else(|| {
                "nested core type inside component instance type with f32 must be rejected"
                    .to_owned()
            })?;
        assert_eq!(inst_err, PolicyViolation::FloatTypeForbidden { ty: "F32" });
    }
    Ok(())
}
