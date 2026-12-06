//! Strict 8-interface WASI 0.2 synchronous `Linker` (7 business interfaces + transitive
//! `wasi:io/poll`), zero OS I/O, deterministic virtual clocks, and seeded ChaCha20 PRNG.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::Duration;

use rand_chacha::ChaCha20Rng;
use rand_chacha::rand_core::{RngCore, SeedableRng};
use wasmtime::component::{HasData, Linker, ResourceTable};
use wasmtime_wasi::clocks::{WasiClocks, WasiClocksView as _};
use wasmtime_wasi::p2::bindings;
use wasmtime_wasi::random::{WasiRandom, WasiRandomView as _};
use wasmtime_wasi::{
    Deterministic, HostMonotonicClock, HostWallClock, WasiCtx, WasiCtxBuilder, WasiCtxView,
    WasiView,
};

use crate::engine::{MAX_RANDOM_BYTES, MAX_RESOURCE_HANDLES};
use crate::limiter::TrackingLimiter;

/// Runtime revocation state for Barrier 3 (`RegHub` Kill-Switch).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginRuntimeState {
    /// Normal active execution.
    Active = 0,
    /// `ADMIN_PARK` / `COMPAT_GATE`: in-flight `TenantTx` drains cleanly without abort.
    Draining = 1,
    /// `SECURITY_REVOKED`: immediate termination (`<= 2 ms`) + `ROLLBACK TO SAVEPOINT`.
    HardRevoked = 2,
}

/// Deterministic wall clock anchored to the transaction's `event_ts_ms` (zero OS clock calls).
pub struct FixedWallClock(pub Duration);

impl HostWallClock for FixedWallClock {
    fn now(&self) -> Duration {
        self.0
    }

    fn resolution(&self) -> Duration {
        Duration::from_millis(1)
    }
}

/// Deterministic monotonic clock advancing by `+1 µs` per invocation (zero OS `clock_gettime`).
pub struct DeterministicMonotonicClock(pub AtomicU64);

impl HostMonotonicClock for DeterministicMonotonicClock {
    fn now(&self) -> u64 {
        self.0.fetch_add(1_000, Ordering::Relaxed)
    }

    fn resolution(&self) -> u64 {
        1_000
    }
}

/// Per-invocation `Store<HostStoreState>` payload isolating WASI context, resource table,
/// memory limiter, Kill-Switch state, and wall-clock deadline.
pub struct HostStoreState {
    /// Bounded WASI component resource table (`<= 256` handles).
    pub table: ResourceTable,
    /// Zero-IO WASI 0.2 context (0 preopens, 0 TCP/UDP/DNS, deterministic clocks & PRNG).
    pub wasi: WasiCtx,
    /// Linear memory quota tracker (`16 MiB` or `64 MiB`, strictly `1` memory).
    pub limiter: TrackingLimiter,
    /// Lock-free Kill-Switch state polled inside `epoch_deadline_callback`.
    pub kill_state: Arc<AtomicU8>,
    /// Server-derived organization prefixed ULID (`org_...`).
    pub org_id: String,
    /// Wall-clock deadline armed INSIDE `spawn_blocking` so pool queueing never triggers false timeout.
    pub wall_deadline: Option<std::time::Instant>,
}

impl HostStoreState {
    /// Creates an isolated zero-IO `HostStoreState` seeded deterministically via `ChaCha20Rng`.
    #[must_use]
    pub fn new(
        org_id: String,
        event_ts_ms: u64,
        rng_seed: [u8; 32],
        max_memory_bytes: usize,
        kill_state: Arc<AtomicU8>,
    ) -> Self {
        let mut table = ResourceTable::new();
        table.set_max_capacity(MAX_RESOURCE_HANDLES);

        let mut seed_16 = [0u8; 16];
        seed_16.copy_from_slice(&rng_seed[0..16]);
        let seed_u128 = u128::from_le_bytes(seed_16);

        let mut chacha = ChaCha20Rng::from_seed(rng_seed);
        let mut deterministic_stream = vec![0u8; usize::try_from(MAX_RANDOM_BYTES).unwrap_or(4096)];
        chacha.fill_bytes(&mut deterministic_stream);
        let insecure_stream = deterministic_stream.clone();

        let wasi = WasiCtxBuilder::new()
            .allow_tcp(false)
            .allow_udp(false)
            .allow_ip_name_lookup(false)
            .wall_clock(FixedWallClock(Duration::from_millis(event_ts_ms)))
            .monotonic_clock(DeterministicMonotonicClock(AtomicU64::new(0)))
            .secure_random(Deterministic::new(deterministic_stream))
            .insecure_random(Deterministic::new(insecure_stream))
            .insecure_random_seed(seed_u128)
            .max_random_size(MAX_RANDOM_BYTES)
            .build();

        Self {
            table,
            wasi,
            limiter: TrackingLimiter::new(max_memory_bytes),
            kill_state,
            org_id,
            wall_deadline: None,
        }
    }
}

impl WasiView for HostStoreState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// Exact 8 WASI 0.2 interfaces permitted on the host `Linker` (7 business + transitive `wasi:io/poll`).
pub const ALLOWED_WASI_INTERFACES: [&str; 8] = [
    "wasi:io/error",
    "wasi:io/poll",
    "wasi:io/streams",
    "wasi:clocks/wall-clock",
    "wasi:clocks/monotonic-clock",
    "wasi:random/random",
    "wasi:random/insecure",
    "wasi:random/insecure-seed",
];

struct HasIo;

impl HasData for HasIo {
    type Data<'a> = &'a mut ResourceTable;
}

/// Registers STRICTLY the 8 [`ALLOWED_WASI_INTERFACES`] on `linker` (synchronous WASI 0.2).
/// Never invokes `wasmtime_wasi::p2::add_to_linker_sync`: any component importing filesystem,
/// sockets, HTTP, or CLI/Env fails immediately at link time (`UnknownImportError`).
pub fn configure_strict_7_interface_linker(
    linker: &mut Linker<HostStoreState>,
) -> wasmtime::Result<()> {
    bindings::sync::io::error::add_to_linker::<HostStoreState, HasIo>(linker, |t| t.ctx().table)?;
    bindings::sync::io::poll::add_to_linker::<HostStoreState, HasIo>(linker, |t| t.ctx().table)?;
    bindings::sync::io::streams::add_to_linker::<HostStoreState, HasIo>(linker, |t| t.ctx().table)?;
    bindings::clocks::wall_clock::add_to_linker::<HostStoreState, WasiClocks>(
        linker,
        HostStoreState::clocks,
    )?;
    bindings::clocks::monotonic_clock::add_to_linker::<HostStoreState, WasiClocks>(
        linker,
        HostStoreState::clocks,
    )?;
    bindings::random::random::add_to_linker::<HostStoreState, WasiRandom>(
        linker,
        HostStoreState::random,
    )?;
    bindings::random::insecure::add_to_linker::<HostStoreState, WasiRandom>(
        linker,
        HostStoreState::random,
    )?;
    bindings::random::insecure_seed::add_to_linker::<HostStoreState, WasiRandom>(
        linker,
        HostStoreState::random,
    )?;
    Ok(())
}
