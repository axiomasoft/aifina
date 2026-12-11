//! Process-private compiled components belonging to the shared batch engine.
use super::component_failed as problem;
use aifina_core::ProblemDetails;
use aifina_wasm_host::{
    DeploymentProfile, SignedCwasmEnvelope, WasmHostRuntime, WorkloadClass,
    load_verified_cwasm_ram, precompile_from_verified_wasm,
};
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use std::sync::{Mutex, OnceLock};
use wasmtime::{Engine, component::Component};

type SourceDigest = [u8; 32];
const RESIDENT_PACKS: usize = 8;
const COMPILE_LANES: usize = 2;

#[derive(Default)]
struct ComponentCache {
    // LRU order. Components are shared, but every invocation gets its own Store.
    resident: Mutex<Vec<(SourceDigest, Component)>>,
    // Concurrent misses for one digest share a compilation. Hits only lock the LRU.
    compilers: [Mutex<()>; COMPILE_LANES],
}

impl ComponentCache {
    fn lookup(&self, digest: &SourceDigest) -> Result<Option<Component>, ProblemDetails> {
        let mut resident = self.resident.lock().map_err(problem)?;
        let Some(index) = resident.iter().position(|(id, _)| id == digest) else {
            return Ok(None);
        };
        let entry = resident.remove(index);
        let component = entry.1.clone();
        resident.push(entry);
        Ok(Some(component))
    }

    fn get_or_compile(
        &self,
        digest: SourceDigest,
        compile: impl FnOnce() -> Result<Component, ProblemDetails>,
    ) -> Result<Component, ProblemDetails> {
        if let Some(component) = self.lookup(&digest)? {
            return Ok(component);
        }
        let _lane = self.compilers[usize::from(digest[0]) % COMPILE_LANES]
            .lock()
            .map_err(problem)?;
        if let Some(component) = self.lookup(&digest)? {
            return Ok(component);
        }
        let component = compile()?;
        let mut resident = self.resident.lock().map_err(problem)?;
        let evicted = (resident.len() == RESIDENT_PACKS).then(|| resident.remove(0));
        resident.push((digest, component.clone()));
        drop(resident);
        drop(evicted);
        Ok(component)
    }
}

pub(super) fn load(
    wasm: &[u8],
    digest: &str,
) -> Result<(&'static WasmHostRuntime, Component), ProblemDetails> {
    // The verified source digest is sufficient within this single immutable engine instance.
    // Full AotCacheKey verification happens before a compiled component is admitted.
    static RUNTIME: OnceLock<Result<(WasmHostRuntime, ComponentCache), String>> = OnceLock::new();
    let wasm_sha256: SourceDigest = Sha256::digest(wasm).into();
    if hex::encode(wasm_sha256) != digest {
        return Err(problem("component digest mismatch"));
    }
    let (runtime, cache) = RUNTIME
        .get_or_init(|| {
            WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)
                .map(|runtime| (runtime, ComponentCache::default()))
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(problem)?;
    let component = cache.get_or_compile(wasm_sha256, || {
        compile_verified(runtime.batch_engine(), wasm, digest, wasm_sha256)
    })?;
    Ok((runtime, component))
}

fn compile_verified(
    engine: &Engine,
    wasm: &[u8],
    digest: &str,
    wasm_sha256: SourceDigest,
) -> Result<Component, ProblemDetails> {
    static SIGNER: OnceLock<Result<SigningKey, String>> = OnceLock::new();
    let signer = SIGNER
        .get_or_init(|| {
            let mut seed = [0; 32];
            getrandom::fill(&mut seed).map_err(|e| e.to_string())?;
            Ok(SigningKey::from_bytes(&seed))
        })
        .as_ref()
        .map_err(problem)?;
    let (binary, key) = precompile_from_verified_wasm(engine, wasm, WorkloadClass::BatchPack, true)
        .map_err(problem)?;
    let cwasm_sha256 = Sha256::digest(&binary).into();
    let msg = SignedCwasmEnvelope::signing_message(
        digest,
        key.engine_compat_hash,
        &wasm_sha256,
        &cwasm_sha256,
    );
    let envelope = SignedCwasmEnvelope {
        plugin_id: digest.into(),
        cache_key: key.clone(),
        wasm_sha256,
        cwasm_sha256,
        signature_ed25519: signer.sign(&msg).to_bytes().to_vec(),
    };
    load_verified_cwasm_ram(
        engine,
        &binary,
        &envelope,
        &key,
        &wasm_sha256,
        &signer.verifying_key(),
    )
    .map_err(problem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Barrier,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };
    use std::time::Duration;

    fn component() -> wasmtime::Result<Component> {
        Component::new(&Engine::default(), wasm_encoder::Component::new().finish())
    }

    #[test]
    fn alternating_packs_share_compilations_and_evict_the_least_recent()
    -> Result<(), Box<dyn std::error::Error>> {
        let compiled = component()?;
        let cache = ComponentCache::default();
        let counts = [AtomicUsize::new(0), AtomicUsize::new(0)];
        let start = Barrier::new(8);
        std::thread::scope(|scope| -> Result<(), ProblemDetails> {
            let mut workers = Vec::new();
            for worker in 0u8..8 {
                let i = worker % 2;
                let start = &start;
                let cache = &cache;
                let compiled = &compiled;
                let count = &counts[usize::from(i)];
                workers.push(scope.spawn(move || {
                    start.wait();
                    cache
                        .get_or_compile([i; 32], || {
                            count.fetch_add(1, Ordering::Relaxed);
                            Ok(compiled.clone())
                        })
                        .map(|_| ())
                }));
            }
            for worker in workers {
                worker
                    .join()
                    .map_err(|_| problem("cache worker panicked"))??;
            }
            Ok(())
        })?;
        for count in counts {
            assert_eq!(count.load(Ordering::Relaxed), 1);
        }
        for i in 2..u8::try_from(RESIDENT_PACKS)? {
            cache.get_or_compile([i; 32], || Ok(compiled.clone()))?;
        }
        // Refresh the first key and then the second. The new pack must evict the third.
        for i in 0..2 {
            cache.get_or_compile([i; 32], || Err(problem("expected a resident pack")))?;
        }
        cache.get_or_compile([255; 32], || Ok(compiled.clone()))?;
        assert!(cache.lookup(&[0; 32])?.is_some());
        assert!(cache.lookup(&[1; 32])?.is_some());
        assert!(cache.lookup(&[2; 32])?.is_none());
        let resident = cache.resident.lock().map_err(problem)?;
        assert_eq!(resident.len(), RESIDENT_PACKS);
        Ok(())
    }

    #[test]
    fn loading_pack_allows_warm_hits_and_other_cold_compilations()
    -> Result<(), Box<dyn std::error::Error>> {
        let cache = ComponentCache::default();
        let compiled = component()?;
        let already_loaded = [2; 32];
        cache.get_or_compile(already_loaded, || Ok(compiled.clone()))?;
        std::thread::scope(|scope| -> Result<(), ProblemDetails> {
            let (entered, wait) = mpsc::channel();
            let (resume, paused) = mpsc::channel();
            let cache = &cache;
            let compiled = &compiled;
            let slow = scope.spawn(move || {
                cache.get_or_compile([0; 32], || {
                    entered.send(()).map_err(problem)?;
                    paused
                        .recv_timeout(Duration::from_secs(5))
                        .map_err(problem)?;
                    Ok(compiled.clone())
                })
            });
            wait.recv_timeout(Duration::from_secs(5)).map_err(problem)?;
            cache.get_or_compile(already_loaded, || Err(problem("unexpected recompile")))?;
            cache.get_or_compile([1; 32], || Ok(compiled.clone()))?;
            resume.send(()).map_err(problem)?;
            slow.join().map_err(|_| problem("compiler panicked"))??;
            Ok(())
        })?;
        let invalid = [254; 32];
        assert!(
            cache
                .get_or_compile(invalid, || Err(problem("compilation failed")))
                .is_err()
        );
        assert!(cache.lookup(&invalid)?.is_none());
        cache.get_or_compile(invalid, || Ok(compiled.clone()))?;
        Ok(())
    }
}
