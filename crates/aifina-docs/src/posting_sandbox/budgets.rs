use super::*;
use aifina_wasm_host::{
    AotError, DeploymentProfile, EPOCH_TICK_MS, SignedCwasmEnvelope, load_verified_cwasm_ram,
    precompile_from_verified_wasm,
};
use sha2::{Digest, Sha256};
use std::sync::Barrier;
use wasm_encoder::{BlockType, Instruction::*};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const TOTAL: i64 = 9_007_199_254_740_993;
const EXPECT: [(&str, &str, i64, i64); 2] = [
    (
        "jln_00000000000000000000000000",
        "acc_01J00000000000000000000051",
        17,
        0,
    ),
    (
        "jln_00000000000000000000000001",
        "acc_01J00000000000000000000062",
        0,
        17,
    ),
];

fn check(sandbox: &PostingSandbox<'_>, event: &PostingEvent<'_>, memory: u64) -> u64 {
    let (delta, fuel, peak) = sandbox.on_post_profiled(event).expect("healthy peer");
    assert_eq!(peak, memory);
    assert_eq!(delta.lines.len(), 2);
    for (line, (id, account, debit, credit)) in delta.lines.iter().zip(EXPECT) {
        assert_eq!(
            (line.line_id.as_str(), line.account_id.as_str()),
            (id, account)
        );
        assert_eq!(
            line.debit,
            Money::new(debit, CurrencyCode::USD).expect("debit")
        );
        assert_eq!(
            line.credit,
            Money::new(credit, CurrencyCode::USD).expect("credit")
        );
    }
    fuel
}

#[test]
fn fresh_store_budgets_isolate_concurrent_postings() -> Result {
    let class = WorkloadClass::MicroHook;
    assert_eq!(
        (class.fuel_budget(), class.max_memory_bytes()),
        (10_000_000, 16_777_216)
    );
    assert_eq!((class.epoch_deadline_ticks(), EPOCH_TICK_MS), (15, 1));
    let runtime = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, true)?;
    let event = PostingEvent {
        extension: &ExtensionId::from_parts(1, 0, 2),
        org: &OrgId::from_parts(1, 0, 3),
        document: &DocumentId::from_parts(1, 0, 1),
        total: WireMoney::new(TOTAL, CurrencyCode::USD),
        kill_state: Arc::new(AtomicU8::new(0)),
    };
    let prepare = |bytes: &[u8]| PostingSandbox::prepare_with_context(&runtime, bytes, "{}".into());
    let healthy = prepare(&posting_guest::guest(TOTAL, "USD")?)?;
    let workload = |ops: &[_]| -> Result<_> {
        Ok(prepare(&posting_guest::metered_guest(
            TOTAL, "USD", 257, ops,
        )?)?)
    };
    let limit = workload(&[I32Const(255), MemoryGrow(0), Drop])?;
    check(&limit, &event, 16_384);
    // A denied memory.grow returns -1. Touch the first byte past the ceiling.
    let excess = workload(&[
        I32Const(256),
        MemoryGrow(0),
        Drop,
        I32Const(16_777_216),
        I32Load8U(wasm_encoder::MemArg {
            offset: 0,
            align: 0,
            memory_index: 0,
        }),
        Drop,
    ])?;
    // Bulk fill is charged per byte. Stay within linear memory on both sides.
    let fill = |bytes| {
        workload(&[
            I32Const(153),
            MemoryGrow(0),
            Drop,
            I32Const(1024),
            I32Const(0),
            I32Const(bytes),
            MemoryFill(0),
        ])
    };
    // The pinned engine charges another 175 for ABI, grow and fixed operations.
    let near = fill(9_999_824)?;
    let fuel = check(&near, &event, 9856);
    assert_eq!(fuel, 9_999_999);
    let exhausted = fill(10_000_000)?;
    // A zero-page grow repeatedly enters the runtime without allocating pages.
    let timeout = workload(&[
        Loop(BlockType::Empty),
        I32Const(0),
        MemoryGrow(0),
        Drop,
        Br(0),
        End,
    ])?;
    for (guest, expected) in [
        (&excess, ("axioma.wasm.memory_limit_exceeded", 422, false)),
        (&exhausted, ("axioma.wasm.out_of_fuel", 422, false)),
        (&timeout, ("INFRA_RETRYABLE", 503, true)),
    ] {
        for workers in [1, 2, 8] {
            let start = Barrier::new(workers);
            std::thread::scope(|scope| {
                for worker in 0..workers {
                    let (event, healthy, start) = (&event, &healthy, &start);
                    scope.spawn(move || {
                        start.wait();
                        if worker == 0 {
                            let began = Instant::now();
                            let error = guest
                                .on_post_profiled(event)
                                .expect_err("budget exceeded")
                                .problem();
                            assert_eq!(
                                (error.code.as_str(), error.status, error.retryable),
                                expected
                            );
                            if expected.2 {
                                assert!(began.elapsed() >= Duration::from_millis(15));
                            }
                        }
                        check(healthy, event, 64);
                    });
                }
            });
        }
    }
    Ok(())
}

fn instantiate_once(sandbox: &PostingSandbox<'_>) -> Result<Duration> {
    let mut store = create_sandboxed_store(
        sandbox.runtime.hook_engine(),
        WorkloadClass::MicroHook,
        OrgId::from_parts(1, 0, 3).to_string(),
        0,
        [0; 32],
        Arc::new(AtomicU8::new(0)),
    )?;
    store.set_epoch_deadline(1);
    let start = Instant::now();
    let _instance = sandbox.guest.instantiate(&mut store)?;
    Ok(start.elapsed())
}

#[test]
fn signed_components_replay_on_verified_aot() -> Result {
    let runtime = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, true)?;
    let engine = runtime.hook_engine();
    let encoded = posting_guest::guest(TOTAL, "USD")?;
    let rust = include_bytes!("../../../aifina-testkit/fixtures/posting/posting.wasm");
    assert_eq!(
        format!("{:x}", Sha256::digest(rust)),
        "55a1e51e37d54331128393510cc93d525fc269f7c961ad414f60ac092996b905"
    );
    for (name, bytes) in [("encoded", encoded.as_slice()), ("wasip2", rust.as_slice())] {
        let start = Instant::now();
        let cold = PostingSandbox::prepare_with_context(&runtime, bytes, "{}".into())?;
        let compile = start.elapsed();
        let first = instantiate_once(&cold)?;
        let (compiled, key) =
            precompile_from_verified_wasm(engine, bytes, WorkloadClass::MicroHook, true)?;
        let wasm_sha256 = Sha256::digest(bytes).into();
        let cwasm_sha256 = Sha256::digest(&compiled).into();
        let plugin_id = ExtensionId::from_parts(1, 0, 2);
        let message = SignedCwasmEnvelope::signing_message(
            plugin_id.as_str(),
            key.engine_compat_hash,
            &wasm_sha256,
            &cwasm_sha256,
        );
        let (public, signature_ed25519) = posting_guest::sign_guest(&message);
        let trusted = public.as_slice().try_into()?;
        let mut envelope = SignedCwasmEnvelope {
            plugin_id: plugin_id.to_string(),
            cache_key: key,
            wasm_sha256,
            cwasm_sha256,
            signature_ed25519,
        };
        let load = |env: &SignedCwasmEnvelope| {
            load_verified_cwasm_ram(
                engine,
                &compiled,
                env,
                &aifina_wasm_host::AotCacheKey::compute(engine, bytes, WorkloadClass::MicroHook),
                &wasm_sha256,
                &trusted,
            )
        };
        envelope.signature_ed25519[0] ^= 1;
        assert!(matches!(load(&envelope), Err(AotError::InvalidSignature)));
        envelope.signature_ed25519[0] ^= 1;
        let warm = PostingSandbox::link(&runtime, load(&envelope)?, bytes.len(), "{}".into())?;
        let mut samples = (0..101)
            .map(|_| instantiate_once(&warm))
            .collect::<Result<Vec<_>>>()?;
        samples.sort_unstable();
        eprintln!(
            "{name} compile+link={compile:?} first={first:?} warm p50={:?} p95={:?} under_50us={}/101",
            samples[50],
            samples[95],
            samples
                .iter()
                .filter(|s| **s < Duration::from_micros(50))
                .count()
        );
        for sandbox in [&cold, &warm, &warm] {
            let mut event = PostingEvent {
                extension: &plugin_id,
                org: &OrgId::from_parts(1, 0, 3),
                document: &DocumentId::from_parts(1, 0, 1),
                total: WireMoney::new(TOTAL, CurrencyCode::USD),
                kill_state: Arc::new(AtomicU8::new(0)),
            };
            sandbox.before_post(&event).map_err(HookFailure::problem)?;
            if name == "encoded" {
                check(sandbox, &event, 64);
            } else {
                let (delta, _, _) = sandbox
                    .on_post_profiled(&event)
                    .map_err(HookFailure::problem)?;
                assert_eq!(delta.lines.len(), 0);
                event.total.minor -= 1;
                let err = sandbox
                    .on_post_profiled(&event)
                    .expect_err("inexact total")
                    .problem();
                assert_eq!((err.code.as_str(), err.status), ("posting-error", 422));
                assert_eq!(err.hint.as_deref(), Some("doc_00000000010000000000000001"));
            }
        }
    }
    Ok(())
}
