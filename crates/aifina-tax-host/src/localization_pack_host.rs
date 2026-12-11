//! Typed `aifina:localization@2.0.0` host over an already verified WASM component.

use aifina_core::ProblemDetails;
use aifina_wasm_host::{HostStoreState, WasmHostRuntime, WorkloadClass, create_sandboxed_store};
use std::sync::{Arc, atomic::AtomicU8};
use std::time::{Duration, Instant};
use wasmtime::{Store, component::Component};

use crate::tax_pack_host::{component_cache, component_failed};

#[expect(
    missing_docs,
    reason = "The generated bindings follow contracts/wit/aifina-localization-2.0.wit verbatim"
)]
mod bindings {
    wasmtime::component::bindgen!({
        path: "../../contracts/wit/aifina-localization-2.0.wit",
        world: "localization-pack",
    });
}

pub use bindings::aifina::localization::types::{
    BatchEvalRequest, BatchEvalResponse, EvalError, EvalOutputItem, Money, RationalRate,
    RoundingMode,
};

/// One guest instance with an isolated batch store for `aifina:localization@2.0.0`.
pub struct LocalizationPackHost {
    guest: bindings::LocalizationPack,
    store: Store<HostStoreState>,
}

fn arm(store: &mut Store<HostStoreState>) -> wasmtime::Result<()> {
    store.data_mut().wall_deadline = Some(Instant::now() + Duration::from_millis(15));
    store.set_epoch_deadline(1);
    store.set_fuel(50_000_000)
}

impl LocalizationPackHost {
    /// Instantiate a verified `localization-pack` component on the batch engine.
    pub fn from_component(
        runtime: &WasmHostRuntime,
        component: &Component,
        org: &str,
        at_ms: u64,
        seed: [u8; 32],
        kill: Arc<AtomicU8>,
    ) -> wasmtime::Result<Self> {
        let engine = runtime.batch_engine();
        let linker = wasmtime::component::Linker::new(engine);
        let mut store = create_sandboxed_store(
            engine,
            WorkloadClass::BatchPack,
            org.to_owned(),
            at_ms,
            seed,
            kill,
        )?;
        arm(&mut store)?;
        let guest = bindings::LocalizationPack::instantiate(&mut store, component, &linker)?;
        Ok(Self { guest, store })
    }

    /// Load a digest-bound `aifina:localization@2.0.0` component into the batch engine.
    pub fn from_verified_source(
        wasm: &[u8],
        digest: &str,
        org: &str,
        now: i64,
    ) -> Result<Self, ProblemDetails> {
        let (runtime, component) = component_cache::load(wasm, digest)?;
        Self::from_component(
            runtime,
            &component,
            org,
            u64::try_from(now).map_err(component_failed)?,
            [0; 32],
            Arc::new(AtomicU8::new(0)),
        )
        .map_err(component_failed)
    }

    /// Execute `evaluate-batch` with per-call fuel/epoch/wall-clock limits.
    pub fn evaluate_batch(
        &mut self,
        request: &BatchEvalRequest,
    ) -> wasmtime::Result<Result<BatchEvalResponse, EvalError>> {
        arm(&mut self.store)?;
        self.guest.call_evaluate_batch(&mut self.store, request)
    }

    /// Remaining fuel after the last export call.
    pub fn remaining_fuel(&self) -> wasmtime::Result<u64> {
        self.store.get_fuel()
    }
}
