use std::fs;
use std::path::Path;

use sha2::{Digest, Sha256};
use wasm_encoder::{
    CodeSection, ComponentBuilder, ComponentExportKind, ExportKind, ExportSection, Function,
    FunctionSection, Instruction, MemorySection, MemoryType, Module, TypeSection, ValType,
};
use wit_parser::{Resolve, Type};

use crate::{
    AotCacheKey, AotError, BANNED_HTTP_CRATE, DeploymentProfile, LOCAL_CWASM_CACHE_MAX_BYTES,
    LOCKED_DETERMINISM_FLAGS, LocalCwasmCache, WasmHostRuntime, WorkloadClass,
    precompile_from_verified_wasm,
};

fn minimal_component(bias: i32) -> Vec<u8> {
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
        maximum: Some(4),
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    core.section(&mems);
    let mut exports = ExportSection::new();
    exports.export("bump", ExportKind::Func, 0);
    exports.export("memory", ExportKind::Memory, 0);
    core.section(&exports);
    let mut code = CodeSection::new();
    let mut f = Function::new([]);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(bias));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::End);
    code.function(&f);
    core.section(&code);

    let mut comp = ComponentBuilder::default();
    let mod_idx = comp.core_module(&core);
    let inst_idx = comp.core_instantiate(mod_idx, []);
    let func_idx = comp.core_alias_export(inst_idx, "bump", ExportKind::Func);
    let (ct_idx, mut func_ty) = comp.type_function();
    func_ty
        .params([(
            "x",
            wasm_encoder::ComponentValType::Primitive(wasm_encoder::PrimitiveValType::S32),
        )])
        .result(Some(wasm_encoder::ComponentValType::Primitive(
            wasm_encoder::PrimitiveValType::S32,
        )));
    let lifted = comp.lift_func(func_idx, ct_idx, []);
    comp.export("bump", ComponentExportKind::Func, lifted, None);
    comp.finish()
}

#[test]
fn determinism_flags_and_release_idle_pool_memory_are_locked()
-> Result<(), Box<dyn std::error::Error>> {
    const {
        assert!(LOCKED_DETERMINISM_FLAGS.cranelift_nan_canonicalization);
        assert!(LOCKED_DETERMINISM_FLAGS.consume_fuel);
        assert!(!LOCKED_DETERMINISM_FLAGS.wasm_relaxed_simd);
        assert!(!LOCKED_DETERMINISM_FLAGS.memory_init_cow);
        assert!(LOCKED_DETERMINISM_FLAGS.pooling_allocator);
    }
    assert_eq!(BANNED_HTTP_CRATE, "wasmtime-wasi-http");

    let rt = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)?;
    rt.release_idle_pool_memory();
    Ok(())
}

#[test]
fn wit_v2_contracts_parse_cleanly_with_zero_floats_and_zero_wasi_http()
-> Result<(), Box<dyn std::error::Error>> {
    let contracts_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/wit");
    for (file, expected_pkg, expected_export) in [
        (
            "aifina-localization-2.0.wit",
            "aifina:localization@2.0.0",
            "evaluate-batch",
        ),
        (
            "aifina-transport-2.0.wit",
            "aifina:transport@2.0.0",
            "handle",
        ),
    ] {
        let path = contracts_dir.join(file);
        let mut resolve = Resolve::new();
        let pkg_id = resolve.push_file(&path)?;
        let pkg = &resolve.packages[pkg_id];
        assert_eq!(pkg.name.to_string(), expected_pkg);
        for &wid in pkg.worlds.values() {
            for key in resolve.worlds[wid].imports.keys() {
                let rendered = resolve.name_world_key(key);
                assert!(
                    !rendered.starts_with("wasi:http/"),
                    "{file} must never import wasi:http/* (found `{rendered}`)"
                );
            }
        }
        let has_export = pkg.worlds.values().any(|&wid| {
            resolve.worlds[wid]
                .exports
                .keys()
                .any(|k| matches!(k, wit_parser::WorldKey::Name(n) if n == expected_export))
        });
        assert!(
            has_export,
            "{file} missing expected export `{expected_export}`"
        );

        for (_, ty) in resolve.types.iter() {
            assert!(
                !matches!(
                    ty.kind,
                    wit_parser::TypeDefKind::Type(Type::F32 | Type::F64)
                ),
                "{file} contains forbidden float type"
            );
        }
    }
    Ok(())
}

#[test]
fn local_cwasm_cache_verifies_hmac_before_deserialize_and_enforces_lru_quota()
-> Result<(), Box<dyn std::error::Error>> {
    let rt = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, true)?;
    let tmp = tempfile::tempdir()?;
    let cache_dir = tmp.path().join("cwasm-cache");
    let hmac_key = [0x5Au8; 32];
    let cache = LocalCwasmCache::new(cache_dir.clone(), hmac_key)?;
    assert_eq!(cache.max_bytes(), LOCAL_CWASM_CACHE_MAX_BYTES);

    let wasm_a = minimal_component(1);
    let sha_a: [u8; 32] = Sha256::digest(&wasm_a).into();
    let (cwasm_a, key_a) =
        precompile_from_verified_wasm(rt.hook_engine(), &wasm_a, WorkloadClass::MicroHook, true)?;

    let path_a = cache.put(&key_a, &sha_a, &cwasm_a)?;
    assert!(
        cache
            .load_verified(rt.hook_engine(), &key_a, &sha_a)?
            .is_some()
    );

    // Wrong local HMAC key must fail closed BEFORE Component::deserialize_file.
    let wrong_key_cache = LocalCwasmCache::new(cache_dir.clone(), [0xA5u8; 32])?;
    let err = wrong_key_cache
        .load_verified(rt.hook_engine(), &key_a, &sha_a)
        .err()
        .ok_or("wrong HMAC key accepted")?;
    assert!(matches!(err, AotError::LocalHmacInvalid));

    // 1-bit disk tamper must fail closed BEFORE Component::deserialize_file.
    let mut tampered = fs::read(&path_a)?;
    let last = tampered.len() - 1;
    tampered[last] ^= 0x01;
    fs::write(&path_a, &tampered)?;
    let err = cache
        .load_verified(rt.hook_engine(), &key_a, &sha_a)
        .err()
        .ok_or("tampered .cwasm accepted")?;
    assert!(matches!(err, AotError::LocalHmacInvalid));

    // Bounded LRU quota evicts older entries when inserting a second artifact.
    let lru_dir = tmp.path().join("cwasm-lru");
    let tight_quota = u64::try_from(cwasm_a.len())?.saturating_add(16);
    let lru_cache = LocalCwasmCache::with_quota(lru_dir, hmac_key, tight_quota)?;
    lru_cache.put(&key_a, &sha_a, &cwasm_a)?;

    let wasm_b = minimal_component(2);
    let sha_b: [u8; 32] = Sha256::digest(&wasm_b).into();
    let (cwasm_b, key_b) =
        precompile_from_verified_wasm(rt.hook_engine(), &wasm_b, WorkloadClass::MicroHook, true)?;
    let key_b_check = AotCacheKey::compute(rt.hook_engine(), &wasm_b, WorkloadClass::MicroHook);
    assert_eq!(key_b, key_b_check);
    lru_cache.put(&key_b, &sha_b, &cwasm_b)?;

    assert!(
        lru_cache
            .load_verified(rt.hook_engine(), &key_a, &sha_a)?
            .is_none(),
        "LRU quota must evict oldest cached .cwasm"
    );
    assert!(
        lru_cache
            .load_verified(rt.hook_engine(), &key_b, &sha_b)?
            .is_some()
    );
    assert!(lru_cache.used_bytes()? <= tight_quota);
    Ok(())
}
