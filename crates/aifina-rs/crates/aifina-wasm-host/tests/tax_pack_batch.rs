//! The same WIT guest handles a compact XML filing, bounded streaming chunks, and hard quotas.
use aifina_wasm_host::{
    DeploymentProfile, WasmHostRuntime, WorkloadClass, create_sandboxed_store,
    tax_pack_host::TaxPackHost, validate_wasm_policy,
};
use sha2::{Digest, Sha256};
use std::sync::{Arc, atomic::AtomicU8};
use std::time::{Duration, Instant};

const ORG: &str = "org_01J00000000000000000000001";

#[test]
fn signed_source_stream_matches_compact_output() -> Result<(), Box<dyn std::error::Error>> {
    let wasm = aifina_testkit::tax_bundle::country_component()?;
    validate_wasm_policy(&wasm, 16 << 20, true)?;
    let sha = hex::encode(Sha256::digest(&wasm));
    let mut guest = TaxPackHost::from_verified_source(&wasm, &sha, ORG, 1000)?;
    let check_fuel = |g: &TaxPackHost| -> Result<(), Box<dyn std::error::Error>> {
        let f = g.remaining_fuel()?;
        assert!(f < 50_000_000 && f > 49_000_000);
        Ok(())
    };
    assert!(guest.run_period_procedure("rollup", "[]")?.is_empty());
    check_fuel(&guest)?;
    let compact = guest.compile_return("general", "1", "2026-03", &[], "[]")?;
    check_fuel(&guest)?;
    assert_eq!(compact.payload_bytes, b"<return/>");
    let compact_sha = Sha256::digest(&compact.payload_bytes);
    for chunks in [
        vec![("main", "[1,2,3]")],
        vec![("main", "[1]"), ("main", "[2,3]")],
    ] {
        let mut bytes = Vec::new();
        guest.stream_return("general", "1", "2026-03", "{}", &[], chunks, |b| {
            bytes.extend_from_slice(b);
            Ok(())
        })?;
        assert_eq!(bytes, compact.payload_bytes);
        assert_eq!(Sha256::digest(&bytes), compact_sha);
        check_fuel(&guest)?;
    }
    for len in [2, 2001] {
        let j = serde_json::json!({"input":{"rows":vec![1;len]},"deltas":[]});
        let input = aifina_core::canonicalize_jcs_string(&j)?;
        let out = aifina_tax::ports::CountryTaxPackRunner::compile_return(
            &mut guest,
            "general",
            "1",
            "2026-03",
            &[("net".into(), -7)],
            &input,
        )?;
        assert_eq!(out, b"<return>-7</return>");
    }
    let long = serde_json::to_string(&vec![1; 2001])?;
    let over = guest.stream_return(
        "general",
        "1",
        "2026-03",
        "{}",
        &[],
        [("main", long.as_str())],
        |_| Ok(()),
    );
    assert!(over.is_err());
    assert!(TaxPackHost::from_verified_source(&wasm, &"0".repeat(64), ORG, 1000).is_err());
    Ok(())
}

fn core_module(body: &[wasm_encoder::Instruction<'_>]) -> Vec<u8> {
    use wasm_encoder::*;
    let mut t = TypeSection::new();
    t.ty().function([], []);
    let mut fn_s = FunctionSection::new();
    fn_s.function(0);
    let mut mem = MemorySection::new();
    let mt = MemoryType {
        minimum: 1,
        maximum: None,
        memory64: false,
        shared: false,
        page_size_log2: None,
    };
    mem.memory(mt);
    let mut exp = ExportSection::new();
    exp.export("run", ExportKind::Func, 0);
    let mut f = Function::new([]);
    for instr in body {
        f.instruction(instr);
    }
    f.instruction(&Instruction::End);
    let mut code = CodeSection::new();
    code.function(&f);
    let mut m = Module::new();
    m.section(&t)
        .section(&fn_s)
        .section(&mem)
        .section(&exp)
        .section(&code);
    m.finish()
}

fn run_batch(
    eng: &wasmtime::Engine,
    module: &wasmtime::Module,
    fuel: u64,
    ms: u64,
) -> wasmtime::Result<(wasmtime::Result<()>, bool)> {
    let flags = Arc::new(AtomicU8::new(0));
    let mut s = create_sandboxed_store(
        eng,
        WorkloadClass::BatchPack,
        ORG.into(),
        1000,
        [0; 32],
        flags,
    )?;
    s.data_mut().wall_deadline = Some(Instant::now() + Duration::from_millis(ms));
    s.set_epoch_deadline(1);
    s.set_fuel(fuel)?;
    let inst = wasmtime::Instance::new(&mut s, module, &[])?;
    let res = inst
        .get_typed_func::<(), ()>(&mut s, "run")?
        .call(&mut s, ());
    Ok((res, s.data().limiter.oom_rejected))
}

#[test]
fn policy_rejects_floats_and_enforces_fuel_epoch_and_memory_caps()
-> Result<(), Box<dyn std::error::Error>> {
    use wasm_encoder::{BlockType, Instruction as I};
    let with_float = core_module(&[I::I64Const(0), I::F64ReinterpretI64, I::Drop]);
    assert!(validate_wasm_policy(&with_float, 16 << 20, true).is_err());
    let rt = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)?;
    let eng = rt.batch_engine();
    let spin = wasmtime::Module::new(
        eng,
        core_module(&[I::Loop(BlockType::Empty), I::Br(0), I::End]),
    )?;
    for (fuel, ms, want) in [
        (50_000_000, 5_000, wasmtime::Trap::OutOfFuel),
        (u64::MAX, 15, wasmtime::Trap::Interrupt),
    ] {
        let (res, _) = run_batch(eng, &spin, fuel, ms)?;
        let err = res.err().ok_or("trap")?;
        assert_eq!(err.downcast_ref::<wasmtime::Trap>(), Some(&want));
    }
    let grow_ops = [
        I::I32Const(1025),
        I::MemoryGrow(0),
        I::I32Const(-1),
        I::I32Ne,
        I::If(BlockType::Empty),
        I::Unreachable,
        I::End,
    ];
    let grow = wasmtime::Module::new(eng, core_module(&grow_ops))?;
    let (res, oom) = run_batch(eng, &grow, 50_000_000, 5_000)?;
    assert!(res.is_ok() || oom);
    Ok(())
}
