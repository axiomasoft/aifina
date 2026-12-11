//! Local HMAC-SHA256 authenticated disk `.cwasm` cache with a hard 30 MiB LRU quota.
//!
//! Security invariant: every cached `.cwasm` file MUST pass constant-time local HMAC-SHA256
//! verification over `(AotCacheKey, wasm_sha256, cwasm_bytes)` and `Engine::detect_precompiled`
//! strictly BEFORE `Component::deserialize_file` is invoked.

use std::collections::VecDeque;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use wasmtime::component::Component;
use wasmtime::{Engine, Precompiled};

use crate::aot_cache::{AotCacheKey, AotError, WASMTIME_PIN_VERSION};

type HmacSha256 = Hmac<Sha256>;

/// Hard disk LRU quota for local AOT `.cwasm` cache (`30 MiB`).
pub const LOCAL_CWASM_CACHE_MAX_BYTES: u64 = 30 * 1024 * 1024;

const HMAC_DOMAIN_PREFIX: &[u8] = b"AIFINA_LOCAL_CWASM_HMAC_V1:";

#[derive(Debug, Clone)]
struct CacheEntry {
    filename: String,
    cwasm_path: PathBuf,
    mac_path: PathBuf,
    size_bytes: u64,
}

/// Process-local disk `.cwasm` cache enforcing HMAC-SHA256 verification before `deserialize_file`
/// and a bounded LRU byte quota (default [`LOCAL_CWASM_CACHE_MAX_BYTES`] = 30 MiB).
pub struct LocalCwasmCache {
    dir: PathBuf,
    hmac_key: [u8; 32],
    max_bytes: u64,
    lru: Mutex<VecDeque<CacheEntry>>,
}

impl LocalCwasmCache {
    /// Creates a new local `.cwasm` cache in `dir` with the hard `30 MiB` LRU quota.
    pub fn new(dir: PathBuf, hmac_key: [u8; 32]) -> Result<Self, AotError> {
        Self::with_quota(dir, hmac_key, LOCAL_CWASM_CACHE_MAX_BYTES)
    }

    /// Creates a local `.cwasm` cache with an explicit byte quota (clamped to `<= 30 MiB`).
    pub fn with_quota(dir: PathBuf, hmac_key: [u8; 32], max_bytes: u64) -> Result<Self, AotError> {
        fs::create_dir_all(&dir).map_err(|e| AotError::CacheIo(e.to_string()))?;
        Ok(Self {
            dir,
            hmac_key,
            max_bytes: max_bytes.min(LOCAL_CWASM_CACHE_MAX_BYTES),
            lru: Mutex::new(VecDeque::new()),
        })
    }

    /// Returns the active byte quota ceiling (`<= 30 MiB`).
    #[must_use]
    pub const fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// Returns total cached `.cwasm` bytes currently tracked by the LRU.
    pub fn used_bytes(&self) -> Result<u64, AotError> {
        let guard = self
            .lru
            .lock()
            .map_err(|e| AotError::CacheIo(format!("cache lock poisoned: {e}")))?;
        Ok(guard.iter().map(|e| e.size_bytes).sum())
    }

    /// Computes the local HMAC-SHA256 tag binding `key`, `wasm_sha256`, and `cwasm_bytes`.
    #[must_use]
    pub fn compute_hmac(
        &self,
        key: &AotCacheKey,
        wasm_sha256: &[u8; 32],
        cwasm_bytes: &[u8],
    ) -> [u8; 32] {
        let mut mac = match HmacSha256::new_from_slice(&self.hmac_key) {
            Ok(m) => m,
            Err(_) => {
                // `HmacSha256` accepts keys of any length; 32-byte key cannot fail.
                return [0u8; 32];
            }
        };
        mac.update(HMAC_DOMAIN_PREFIX);
        mac.update(WASMTIME_PIN_VERSION.as_bytes());
        mac.update(key.filename().as_bytes());
        mac.update(&key.engine_compat_hash.to_le_bytes());
        mac.update(wasm_sha256);
        let cwasm_sha: [u8; 32] = Sha256::digest(cwasm_bytes).into();
        mac.update(&cwasm_sha);
        mac.update(cwasm_bytes);
        mac.finalize().into_bytes().into()
    }

    /// Persists verified `cwasm_bytes` and its detached `.hmac` sidecar while enforcing the LRU quota.
    pub fn put(
        &self,
        key: &AotCacheKey,
        wasm_sha256: &[u8; 32],
        cwasm_bytes: &[u8],
    ) -> Result<PathBuf, AotError> {
        if Engine::detect_precompiled(cwasm_bytes) != Some(Precompiled::Component) {
            return Err(AotError::NotPrecompiledComponent);
        }
        let size = u64::try_from(cwasm_bytes.len()).unwrap_or(u64::MAX);
        if size > self.max_bytes {
            return Err(AotError::CacheQuotaExceeded {
                size_bytes: size,
                max_bytes: self.max_bytes,
            });
        }

        let filename = key.filename();
        let cwasm_path = self.dir.join(&filename);
        let mac_path = self.dir.join(format!("{filename}.hmac"));
        let tag = self.compute_hmac(key, wasm_sha256, cwasm_bytes);

        let mut guard = self
            .lru
            .lock()
            .map_err(|e| AotError::CacheIo(format!("cache lock poisoned: {e}")))?;
        guard.retain(|e| e.filename != filename);
        let mut used: u64 = guard.iter().map(|e| e.size_bytes).sum();
        while used.saturating_add(size) > self.max_bytes {
            let Some(evicted) = guard.pop_front() else {
                break;
            };
            used = used.saturating_sub(evicted.size_bytes);
            let _ = fs::remove_file(&evicted.cwasm_path);
            let _ = fs::remove_file(&evicted.mac_path);
        }

        write_atomic(&cwasm_path, cwasm_bytes)?;
        write_atomic(&mac_path, hex::encode(tag).as_bytes())?;
        guard.push_back(CacheEntry {
            filename,
            cwasm_path: cwasm_path.clone(),
            mac_path,
            size_bytes: size,
        });
        Ok(cwasm_path)
    }

    /// Loads a cached `.cwasm` file ONLY AFTER verifying its local HMAC-SHA256 tag and precompiled
    /// component header; invokes `Component::deserialize_file` on a freshly verified file handle.
    #[expect(
        unsafe_code,
        reason = "Component::deserialize_file requires unsafe; guarded by constant-time local HMAC-SHA256 + AotCacheKey + Precompiled::Component checks"
    )]
    pub fn load_verified(
        &self,
        engine: &Engine,
        key: &AotCacheKey,
        expected_wasm_sha256: &[u8; 32],
    ) -> Result<Option<Component>, AotError> {
        let filename = key.filename();
        let cwasm_path = self.dir.join(&filename);
        let mac_path = self.dir.join(format!("{filename}.hmac"));
        if !cwasm_path.exists() || !mac_path.exists() {
            return Ok(None);
        }

        let cwasm_bytes = fs::read(&cwasm_path).map_err(|e| AotError::CacheIo(e.to_string()))?;
        let mac_hex =
            fs::read_to_string(&mac_path).map_err(|e| AotError::CacheIo(e.to_string()))?;
        let stored_tag = hex::decode(mac_hex.trim()).map_err(|_| AotError::LocalHmacInvalid)?;
        if stored_tag.len() != 32 {
            return Err(AotError::LocalHmacInvalid);
        }
        let expected_tag = self.compute_hmac(key, expected_wasm_sha256, &cwasm_bytes);
        if !bool::from(stored_tag.as_slice().ct_eq(&expected_tag)) {
            return Err(AotError::LocalHmacInvalid);
        }
        if Engine::detect_precompiled(&cwasm_bytes) != Some(Precompiled::Component) {
            return Err(AotError::NotPrecompiledComponent);
        }

        // Refresh LRU recency before deserializing.
        if let Ok(mut guard) = self.lru.lock()
            && let Some(pos) = guard.iter().position(|e| e.filename == filename)
            && let Some(entry) = guard.remove(pos)
        {
            guard.push_back(entry);
        }

        // SAFETY: Local HMAC-SHA256 over `(AotCacheKey, expected_wasm_sha256, cwasm_bytes)` and
        // `Engine::detect_precompiled == Some(Precompiled::Component)` just succeeded.
        let component = unsafe { Component::deserialize_file(engine, &cwasm_path) }
            .map_err(|e| AotError::Wasmtime(e.to_string()))?;
        Ok(Some(component))
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), AotError> {
    let tmp = path.with_extension("tmp");
    let mut f = fs::File::create(&tmp).map_err(|e| AotError::CacheIo(e.to_string()))?;
    f.write_all(bytes)
        .map_err(|e| AotError::CacheIo(e.to_string()))?;
    f.sync_all().map_err(|e| AotError::CacheIo(e.to_string()))?;
    drop(f);
    fs::rename(&tmp, path).map_err(|e| AotError::CacheIo(e.to_string()))?;
    Ok(())
}
