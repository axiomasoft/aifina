//! Material #24 hardening & CVE regression test matrix (`aifina-wasm-host`, Wasmtime `=51.0.1` `p2` ONLY):
//! - `t01`: Multiple linear memories rejected by policy scanner AND `HookEngine`
//! - `t02`: OOM beyond `16 MiB` (`HookEngine`) and `64 MiB` (`BatchEngine`) rejected via `TrackingLimiter`
//! - `t03`: Zero-float static scanner rejects `f32`/`f64` opcodes
//! - `t04`: `br_table` > `65_520` targets rejected BEFORE `Validator` (`CVE-2026-27204` guard)
//! - `t05`: Strict 8-interface WASI 0.2 `Linker` (0 FS/Sockets/HTTP/CLI) + banned import rejection
//! - `t06`: AOT `.cwasm` cache (`AotCacheKey` on `blake3` + `"51.0.1"`, Ed25519 `verify_strict`,
//!   1-bit tamper -> `CwasmDigestMismatch`, bad key -> `InvalidSignature`, untrusted raw bytes ->
//!   `NotPrecompiledComponent`, Linux `memfd_create` `F_SEAL_WRITE` returning `EPERM` on `write()`)
//! - `t07`: `PAGEMAP_SCAN` kernel version gate (`6.7..=6.12` only; `7.0.0` & `6.6.x` return `false`).

use std::sync::Arc;
use std::sync::atomic::AtomicU8;

use aifina_wasm_host::{
    ALLOWED_WASI_INTERFACES, AotCacheKey, AotError, BATCH_MAX_MEMORY_BYTES, DeploymentProfile,
    HOOK_MAX_MEMORY_BYTES, MAX_BR_TABLE_TARGETS, PluginRuntimeState, PolicyViolation,
    SignedCwasmEnvelope, WASMTIME_PIN_VERSION, WasmHostRuntime, WorkloadClass,
    create_sandboxed_store, kernel_release_allows_pagemap_scan, load_verified_cwasm_ram,
    precompile_from_verified_wasm, validate_wasm_policy,
};
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use wasm_encoder::{
    CodeSection, ComponentBuilder, ComponentExportKind, EntityType, ExportKind, ExportSection,
    Function, FunctionSection, Instruction, MemorySection, MemoryType, Module, TypeSection,
    ValType,
};
use wasmtime::{Module as WasmModule, Store};

/// Builds a minimal valid WASI 0.2 Component exporting `add(a: s32, b: s32) -> s32` (zero floats).
fn build_minimal_valid_component() -> Vec<u8> {
    let mut core = Module::new();
    let mut types = TypeSection::new();
    types
        .ty()
        .function([ValType::I32, ValType::I32], [ValType::I32]);
    core.section(&types);
    let mut funcs = FunctionSection::new();
    funcs.function(0);
    core.section(&funcs);
    let mut mems = MemorySection::new();
    mems.memory(MemoryType {
        minimum: 1,
        maximum: Some(16),
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    core.section(&mems);
    let mut exports = ExportSection::new();
    exports.export("add", ExportKind::Func, 0);
    exports.export("memory", ExportKind::Memory, 0);
    core.section(&exports);
    let mut code = CodeSection::new();
    let mut f = Function::new([]);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::End);
    code.function(&f);
    core.section(&code);

    let mut comp = ComponentBuilder::default();
    let mod_idx = comp.core_module(&core);
    let inst_idx = comp.core_instantiate(mod_idx, []);
    let func_idx = comp.core_alias_export(inst_idx, "add", ExportKind::Func);
    let (ct_idx, mut func_ty) = comp.type_function();
    func_ty
        .params([
            (
                "a",
                wasm_encoder::ComponentValType::Primitive(wasm_encoder::PrimitiveValType::S32),
            ),
            (
                "b",
                wasm_encoder::ComponentValType::Primitive(wasm_encoder::PrimitiveValType::S32),
            ),
        ])
        .result(Some(wasm_encoder::ComponentValType::Primitive(
            wasm_encoder::PrimitiveValType::S32,
        )));
    let lifted = comp.lift_func(func_idx, ct_idx, []);
    comp.export("add", ComponentExportKind::Func, lifted, None);
    comp.finish()
}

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

#[test]
fn t04_br_table_over_65520_rejected_before_validator() -> Result<(), String> {
    let mut module = Module::new();
    let mut types = TypeSection::new();
    types.ty().function([ValType::I32], []);
    module.section(&types);
    let mut funcs = FunctionSection::new();
    funcs.function(0);
    module.section(&funcs);
    let mut code = CodeSection::new();
    let mut f = Function::new([]);
    f.instruction(&Instruction::Block(wasm_encoder::BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    let targets = vec![0u32; (MAX_BR_TABLE_TARGETS as usize) + 1];
    f.instruction(&Instruction::BrTable(targets.into(), 0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    code.function(&f);
    module.section(&code);
    let bytes = module.finish();

    let err = validate_wasm_policy(&bytes, 8 * 1024 * 1024, true)
        .err()
        .ok_or_else(|| "br_table > 65_520 must be rejected pre-Validator".to_owned())?;
    assert!(matches!(err, PolicyViolation::BrTableTooLarge { .. }));
    Ok(())
}

#[test]
fn t05_banned_wasi_imports_rejected_and_strict_8_interface_linker() -> Result<(), String> {
    assert_eq!(ALLOWED_WASI_INTERFACES.len(), 8);
    assert!(ALLOWED_WASI_INTERFACES.contains(&"wasi:io/poll"));
    for iface in ALLOWED_WASI_INTERFACES {
        assert!(!iface.starts_with("wasi:filesystem"));
        assert!(!iface.starts_with("wasi:sockets"));
        assert!(!iface.starts_with("wasi:http"));
        assert!(!iface.starts_with("wasi:cli"));
    }

    // Core module importing a banned WASI namespace must fail validate_wasm_policy!
    for banned in [
        "wasi:filesystem/types@0.2.0",
        "wasi:sockets/tcp@0.2.0",
        "wasi:http/outgoing-handler@0.2.0",
        "wasi:cli/environment@0.2.0",
    ] {
        let mut m = Module::new();
        let mut ts = TypeSection::new();
        ts.ty().function([], []);
        m.section(&ts);
        let mut imps = wasm_encoder::ImportSection::new();
        imps.import(banned, "open", EntityType::Function(0));
        m.section(&imps);
        let bytes = m.finish();
        let err = validate_wasm_policy(&bytes, 1024 * 1024, true)
            .err()
            .ok_or_else(|| format!("banned import `{banned}` must be rejected"))?;
        assert!(matches!(err, PolicyViolation::ForbiddenImport { .. }));
    }

    // Strict 8-interface linker initializes and pre-instantiates a valid Component cleanly!
    let rt = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)
        .map_err(|e| e.to_string())?;
    let linker = rt
        .build_strict_linker(WorkloadClass::MicroHook)
        .map_err(|e| e.to_string())?;
    let comp_bytes = build_minimal_valid_component();
    validate_wasm_policy(&comp_bytes, 1024 * 1024, true).map_err(|e| e.to_string())?;
    let comp = wasmtime::component::Component::new(rt.hook_engine(), &comp_bytes)
        .map_err(|e| e.to_string())?;
    let _pre = linker.instantiate_pre(&comp).map_err(|e| e.to_string())?;
    Ok(())
}

#[test]
fn t06_aot_cwasm_ed25519_verify_strict_tamper_and_linux_memfd_seals() -> Result<(), String> {
    let rt = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)
        .map_err(|e| e.to_string())?;
    let comp_bytes = build_minimal_valid_component();
    let wasm_sha256: [u8; 32] = Sha256::digest(&comp_bytes).into();

    let (cwasm, key) = precompile_from_verified_wasm(
        rt.hook_engine(),
        &comp_bytes,
        WorkloadClass::MicroHook,
        true,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(key.wasmtime_version, WASMTIME_PIN_VERSION);
    let key2 = AotCacheKey::compute(rt.hook_engine(), &comp_bytes, WorkloadClass::MicroHook);
    assert_eq!(key, key2);
    let batch_key = AotCacheKey::compute(rt.batch_engine(), &comp_bytes, WorkloadClass::BatchPack);
    assert_ne!(key.filename(), batch_key.filename());

    let signing_key = SigningKey::from_bytes(&[0x42u8; 32]);
    let verifying_key = signing_key.verifying_key();
    let cwasm_sha256: [u8; 32] = Sha256::digest(&cwasm).into();
    let msg = SignedCwasmEnvelope::signing_message(
        "ext_test_01",
        key.engine_compat_hash,
        &wasm_sha256,
        &cwasm_sha256,
    );
    let sig = signing_key.sign(&msg);
    let env = SignedCwasmEnvelope {
        plugin_id: "ext_test_01".to_owned(),
        cache_key: key.clone(),
        wasm_sha256,
        cwasm_sha256,
        signature_ed25519: sig.to_bytes().to_vec(),
    };

    // 1. Valid RAM load succeeds!
    let _comp = load_verified_cwasm_ram(
        rt.hook_engine(),
        &cwasm,
        &env,
        &key,
        &wasm_sha256,
        &verifying_key,
    )
    .map_err(|e| e.to_string())?;

    // 2. 1-bit tamper in `.cwasm` -> CwasmDigestMismatch!
    let mut tampered = cwasm.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0x01;
    let err_tamper = load_verified_cwasm_ram(
        rt.hook_engine(),
        &tampered,
        &env,
        &key,
        &wasm_sha256,
        &verifying_key,
    )
    .err()
    .ok_or_else(|| "1-bit .cwasm tamper must be rejected".to_owned())?;
    assert!(matches!(err_tamper, AotError::CwasmDigestMismatch));

    // 3. Wrong verifying key -> InvalidSignature!
    let wrong_vk = SigningKey::from_bytes(&[0x99u8; 32]).verifying_key();
    let err_key = load_verified_cwasm_ram(
        rt.hook_engine(),
        &cwasm,
        &env,
        &key,
        &wasm_sha256,
        &wrong_vk,
    )
    .err()
    .ok_or_else(|| "wrong Ed25519 key must be rejected".to_owned())?;
    assert!(matches!(err_key, AotError::InvalidSignature));

    // 4. Signed garbage (not precompiled Wasmtime component) -> NotPrecompiledComponent!
    let fake_cwasm = b"NOT_A_CWASM_ELF_IMAGE".to_vec();
    let fake_sha: [u8; 32] = Sha256::digest(&fake_cwasm).into();
    let fake_msg = SignedCwasmEnvelope::signing_message(
        "ext_test_01",
        key.engine_compat_hash,
        &wasm_sha256,
        &fake_sha,
    );
    let fake_env = SignedCwasmEnvelope {
        plugin_id: "ext_test_01".to_owned(),
        cache_key: key.clone(),
        wasm_sha256,
        cwasm_sha256: fake_sha,
        signature_ed25519: signing_key.sign(&fake_msg).to_bytes().to_vec(),
    };
    let err_fake = load_verified_cwasm_ram(
        rt.hook_engine(),
        &fake_cwasm,
        &fake_env,
        &key,
        &wasm_sha256,
        &verifying_key,
    )
    .err()
    .ok_or_else(|| "non-component bytes must fail detect_precompiled".to_owned())?;
    assert!(matches!(err_fake, AotError::NotPrecompiledComponent));

    // 5. Linux sealed memfd loader: verifies F_SEAL_WRITE rejects subsequent write() with EPERM!
    #[cfg(target_os = "linux")]
    {
        use std::io::Write;
        let (_sealed_comp, owned_fd) = aifina_wasm_host::load_verified_cwasm_sealed_memfd(
            rt.hook_engine(),
            &cwasm,
            &env,
            &key,
            &wasm_sha256,
            &verifying_key,
        )
        .map_err(|e| e.to_string())?;
        let mut f = std::fs::File::from(owned_fd);
        let write_err = f
            .write_all(b"tamper")
            .err()
            .ok_or_else(|| "sealed memfd must reject write() with EPERM".to_owned())?;
        assert_eq!(
            write_err.raw_os_error(),
            Some(libc::EPERM),
            "expected EPERM on write to F_SEAL_WRITE memfd, got {write_err}"
        );
    }
    Ok(())
}

#[test]
fn t07_pagemap_scan_kernel_version_gate() {
    assert!(kernel_release_allows_pagemap_scan("6.7.0"));
    assert!(kernel_release_allows_pagemap_scan("6.8.12-generic"));
    assert!(kernel_release_allows_pagemap_scan("6.12.5-arch1"));
    assert!(!kernel_release_allows_pagemap_scan("6.6.99"));
    assert!(!kernel_release_allows_pagemap_scan("6.13.0"));
    assert!(!kernel_release_allows_pagemap_scan("7.0.0-31-generic"));
    assert!(!kernel_release_allows_pagemap_scan("5.15.0"));
}
