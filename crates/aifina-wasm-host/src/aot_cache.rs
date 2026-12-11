//! TOCTOU-safe AOT `.cwasm` cache keyed on `blake3` + Ed25519 `verify_strict` +
//! `engine.detect_precompiled` + Linux `memfd_create` with irreversible `F_ADD_SEALS`.

use std::hash::{Hash, Hasher};

use blake3::Hash as Blake3Hash;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wasmtime::component::Component;
use wasmtime::{Engine, Precompiled};

use crate::engine::WorkloadClass;
use crate::policy::{MAX_HOOK_WASM_BYTES, validate_wasm_policy};

/// Exact pinned Wasmtime version folded into `AotCacheKey`.
pub const WASMTIME_PIN_VERSION: &str = "51.0.1";

/// Deterministic cross-release `Hasher` backed by `blake3`.
struct Blake3StdHasher(blake3::Hasher);

impl Hasher for Blake3StdHasher {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    fn finish(&self) -> u64 {
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.0.finalize().as_bytes()[..8]);
        u64::from_le_bytes(b)
    }
}

/// Deterministic composite AOT `.cwasm` cache key.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AotCacheKey {
    /// Hex-encoded BLAKE3 digest of raw `.wasm` source bytes.
    pub wasm_blake3_hex: String,
    /// Exact pinned Wasmtime version (`"51.0.1"`).
    pub wasmtime_version: String,
    /// Host target triple.
    pub target_triple: String,
    /// Host CPU ISA feature fingerprint.
    pub cpu_features: String,
    /// Deterministic Cranelift compiler flag summary.
    pub compiler_flags: String,
    /// Stable BLAKE3-folded `engine.precompile_compatibility_hash()`.
    pub engine_compat_hash: u64,
}

impl AotCacheKey {
    /// Computes the deterministic cache key for `wasm_bytes` on `engine` and `workload`.
    #[must_use]
    pub fn compute(engine: &Engine, wasm_bytes: &[u8], workload: WorkloadClass) -> Self {
        let b3: Blake3Hash = blake3::hash(wasm_bytes);
        let mut h = Blake3StdHasher(blake3::Hasher::new());
        engine.precompile_compatibility_hash().hash(&mut h);
        WASMTIME_PIN_VERSION.hash(&mut h);
        let engine_compat_hash = h.finish();

        let compiler_flags = match workload {
            WorkloadClass::MicroHook => {
                "opt=speed;nan_canon=1;relaxed_simd=0;mem64=0;gc=0;threads=0;max_mem=16MiB"
            }
            WorkloadClass::BatchPack => {
                "opt=speed;nan_canon=1;relaxed_simd=0;mem64=0;gc=0;threads=0;max_mem=64MiB"
            }
        };

        Self {
            wasm_blake3_hex: b3.to_hex().to_string(),
            wasmtime_version: WASMTIME_PIN_VERSION.to_owned(),
            target_triple: current_target_triple().to_owned(),
            cpu_features: current_cpu_features_id(),
            compiler_flags: compiler_flags.to_owned(),
            engine_compat_hash,
        }
    }

    /// Computes a collision-resistant `.cwasm` cache filename.
    #[must_use]
    pub fn filename(&self) -> String {
        let mut h = blake3::Hasher::new();
        h.update(self.wasm_blake3_hex.as_bytes());
        h.update(self.wasmtime_version.as_bytes());
        h.update(self.target_triple.as_bytes());
        h.update(self.cpu_features.as_bytes());
        h.update(self.compiler_flags.as_bytes());
        h.update(&self.engine_compat_hash.to_le_bytes());
        format!("{}.cwasm", h.finalize().to_hex())
    }
}

fn current_target_triple() -> &'static str {
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    {
        "x86_64-unknown-linux-gnu"
    }
    #[cfg(all(target_arch = "aarch64", target_os = "linux"))]
    {
        "aarch64-unknown-linux-gnu"
    }
    #[cfg(all(target_arch = "x86_64", target_os = "windows"))]
    {
        "x86_64-pc-windows-msvc"
    }
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    {
        "aarch64-apple-darwin"
    }
    #[cfg(all(target_arch = "x86_64", target_os = "macos"))]
    {
        "x86_64-apple-darwin"
    }
    #[cfg(not(any(
        all(target_arch = "x86_64", target_os = "linux"),
        all(target_arch = "aarch64", target_os = "linux"),
        all(target_arch = "x86_64", target_os = "windows"),
        all(target_arch = "aarch64", target_os = "macos"),
        all(target_arch = "x86_64", target_os = "macos"),
    )))]
    {
        "unknown-target"
    }
}

fn current_cpu_features_id() -> String {
    #[cfg(target_arch = "x86_64")]
    {
        format!(
            "sse42={};avx2={};bmi2={}",
            u8::from(std::arch::is_x86_feature_detected!("sse4.2")),
            u8::from(std::arch::is_x86_feature_detected!("avx2")),
            u8::from(std::arch::is_x86_feature_detected!("bmi2")),
        )
    }
    #[cfg(target_arch = "aarch64")]
    {
        "neon=1".to_owned()
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        "generic".to_owned()
    }
}

/// Signed Ed25519 envelope binding a precompiled `.cwasm` artifact to its source `.wasm` and `AotCacheKey`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedCwasmEnvelope {
    /// Plugin or pack identifier.
    pub plugin_id: String,
    /// Composite AOT cache key.
    pub cache_key: AotCacheKey,
    /// SHA-256 digest of source `.wasm`.
    pub wasm_sha256: [u8; 32],
    /// SHA-256 digest of precompiled `.cwasm`.
    pub cwasm_sha256: [u8; 32],
    /// Raw 64-byte Ed25519 signature over `signing_message()`.
    pub signature_ed25519: Vec<u8>,
}

impl SignedCwasmEnvelope {
    /// Constructs the canonical byte message covered by Ed25519 signature.
    #[must_use]
    pub fn signing_message(
        plugin_id: &str,
        engine_compat_hash: u64,
        wasm_sha256: &[u8; 32],
        cwasm_sha256: &[u8; 32],
    ) -> Vec<u8> {
        let mut msg = Vec::with_capacity(128 + plugin_id.len());
        msg.extend_from_slice(b"AIFINA_CWASM_V2:");
        msg.extend_from_slice(plugin_id.as_bytes());
        msg.extend_from_slice(&engine_compat_hash.to_le_bytes());
        msg.extend_from_slice(wasm_sha256);
        msg.extend_from_slice(cwasm_sha256);
        msg
    }
}

/// Errors produced during AOT precompilation or verified `.cwasm` deserialization.
#[derive(Debug, thiserror::Error)]
pub enum AotError {
    /// Static policy scan failed before AOT compile.
    #[error("policy check failed before AOT compile: {0}")]
    Policy(#[from] crate::policy::PolicyViolation),
    /// Source `.wasm` SHA-256 mismatch.
    #[error("source wasm SHA-256 mismatch")]
    WasmDigestMismatch,
    /// `AotCacheKey` / engine compatibility mismatch.
    #[error("AOT cache key / Engine compatibility mismatch — recompile from signed .wasm")]
    CacheKeyMismatch,
    /// `.cwasm` SHA-256 mismatch (tampered artifact).
    #[error("cwasm SHA-256 mismatch (tampered artifact)")]
    CwasmDigestMismatch,
    /// Ed25519 signature verification failed.
    #[error("Ed25519 signature verification failed for .cwasm envelope")]
    InvalidSignature,
    /// Bytes are not a precompiled Wasmtime Component.
    #[error("bytes are not a precompiled Wasmtime Component")]
    NotPrecompiledComponent,
    /// Underlying Wasmtime precompile or deserialize failure.
    #[error("wasmtime precompile/deserialize failed: {0}")]
    Wasmtime(String),
    /// Linux `memfd_create` or `F_ADD_SEALS` failure.
    #[error("memfd_create / F_ADD_SEALS failed: {0}")]
    Memfd(String),
    /// Local HMAC-SHA256 verification failed for cached `.cwasm` before `deserialize_file`.
    #[error("local HMAC-SHA256 verification failed for cached .cwasm")]
    LocalHmacInvalid,
    /// Single `.cwasm` artifact exceeds the configured LRU cache byte quota.
    #[error("cached .cwasm size {size_bytes} bytes exceeds local cache quota {max_bytes} bytes")]
    CacheQuotaExceeded {
        /// Artifact size in bytes.
        size_bytes: u64,
        /// Active cache quota in bytes.
        max_bytes: u64,
    },
    /// Disk I/O or lock error in the local `.cwasm` cache.
    #[error("local .cwasm cache I/O error: {0}")]
    CacheIo(String),
}

/// Compiles a verified source `.wasm` component into `.cwasm` bytes and its [`AotCacheKey`].
/// Untrusted external `.cwasm` bytes are rejected by [`validate_wasm_policy`] before Cranelift runs.
pub fn precompile_from_verified_wasm(
    engine: &Engine,
    wasm_bytes: &[u8],
    workload: WorkloadClass,
    enforce_zero_float: bool,
) -> Result<(Vec<u8>, AotCacheKey), AotError> {
    let cap = match workload {
        WorkloadClass::MicroHook => MAX_HOOK_WASM_BYTES,
        WorkloadClass::BatchPack => 16 * 1024 * 1024,
    };
    validate_wasm_policy(wasm_bytes, cap, enforce_zero_float)?;

    let key = AotCacheKey::compute(engine, wasm_bytes, workload);
    let cwasm = engine
        .precompile_component(wasm_bytes)
        .map_err(|e| AotError::Wasmtime(e.to_string()))?;
    Ok((cwasm, key))
}

fn verify_cwasm_in_ram(
    engine: &Engine,
    cwasm_bytes: &[u8],
    envelope: &SignedCwasmEnvelope,
    expected_key: &AotCacheKey,
    expected_wasm_sha256: &[u8; 32],
    trusted_aot_key: &VerifyingKey,
) -> Result<(), AotError> {
    if &envelope.wasm_sha256 != expected_wasm_sha256 {
        return Err(AotError::WasmDigestMismatch);
    }
    if &envelope.cache_key != expected_key {
        return Err(AotError::CacheKeyMismatch);
    }
    // Double-check live engine compatibility hash against the envelope key.
    let mut live_h = Blake3StdHasher(blake3::Hasher::new());
    engine.precompile_compatibility_hash().hash(&mut live_h);
    WASMTIME_PIN_VERSION.hash(&mut live_h);
    if envelope.cache_key.engine_compat_hash != live_h.finish() {
        return Err(AotError::CacheKeyMismatch);
    }
    let actual_cwasm_sha: [u8; 32] = Sha256::digest(cwasm_bytes).into();
    if actual_cwasm_sha != envelope.cwasm_sha256 {
        return Err(AotError::CwasmDigestMismatch);
    }

    let sig_arr: [u8; 64] = envelope
        .signature_ed25519
        .as_slice()
        .try_into()
        .map_err(|_| AotError::InvalidSignature)?;
    let msg = SignedCwasmEnvelope::signing_message(
        &envelope.plugin_id,
        envelope.cache_key.engine_compat_hash,
        &envelope.wasm_sha256,
        &actual_cwasm_sha,
    );
    let sig = Signature::from_bytes(&sig_arr);
    trusted_aot_key
        .verify_strict(&msg, &sig)
        .map_err(|_| AotError::InvalidSignature)?;

    if Engine::detect_precompiled(cwasm_bytes) != Some(Precompiled::Component) {
        return Err(AotError::NotPrecompiledComponent);
    }
    Ok(())
}

/// Primary TOCTOU-safe loader (all micro-hooks & Desktop): verifies in RAM and deserializes from slice.
#[allow(unsafe_code)]
pub fn load_verified_cwasm_ram(
    engine: &Engine,
    cwasm_bytes: &[u8],
    envelope: &SignedCwasmEnvelope,
    expected_key: &AotCacheKey,
    expected_wasm_sha256: &[u8; 32],
    trusted_aot_key: &VerifyingKey,
) -> Result<Component, AotError> {
    verify_cwasm_in_ram(
        engine,
        cwasm_bytes,
        envelope,
        expected_key,
        expected_wasm_sha256,
        trusted_aot_key,
    )?;

    // SAFETY: `cwasm_bytes` is an immutable process-private slice (0 TOCTOU) verified by SHA-256,
    // strict Ed25519 signature, `AotCacheKey` (`engine.precompile_compatibility_hash()`), and
    // `engine.detect_precompiled == Some(Precompiled::Component)`.
    let comp = unsafe { Component::deserialize(engine, cwasm_bytes) }
        .map_err(|e| AotError::Wasmtime(e.to_string()))?;
    comp.initialize_copy_on_write_image()
        .map_err(|e| AotError::Wasmtime(e.to_string()))?;
    Ok(comp)
}

/// Linux Cloud zero-copy loader for heavy country packs: writes verified `.cwasm` into an anonymous
/// `memfd_create` sealed with `F_SEAL_WRITE | F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL` (0 TOCTOU).
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn load_verified_cwasm_sealed_memfd(
    engine: &Engine,
    cwasm_bytes: &[u8],
    envelope: &SignedCwasmEnvelope,
    expected_key: &AotCacheKey,
    expected_wasm_sha256: &[u8; 32],
    trusted_aot_key: &VerifyingKey,
) -> Result<(Component, std::os::fd::OwnedFd), AotError> {
    use std::ffi::CString;
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    verify_cwasm_in_ram(
        engine,
        cwasm_bytes,
        envelope,
        expected_key,
        expected_wasm_sha256,
        trusted_aot_key,
    )?;

    let name = CString::new("aifina-cwasm").map_err(|e| AotError::Memfd(e.to_string()))?;
    // SAFETY: `name` is a valid NUL-terminated C string; returned fd checked for `>= 0`.
    let raw_fd =
        unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING) };
    if raw_fd < 0 {
        return Err(AotError::Memfd(std::io::Error::last_os_error().to_string()));
    }
    // SAFETY: `raw_fd` is a freshly created valid file descriptor transferred into `OwnedFd`.
    let owned_fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    let mut file = std::fs::File::from(owned_fd);
    file.write_all(cwasm_bytes)
        .map_err(|e| AotError::Memfd(e.to_string()))?;

    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;
    // SAFETY: `file.as_raw_fd()` is an open memfd created with `MFD_ALLOW_SEALING`.
    let rc = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) };
    if rc < 0 {
        return Err(AotError::Memfd(std::io::Error::last_os_error().to_string()));
    }

    let proc_path = format!("/proc/self/fd/{}", file.as_raw_fd());
    // SAFETY: Anonymous memfd is irreversibly write/resize-sealed (0 TOCTOU) and passed SHA-256,
    // Ed25519 `verify_strict`, `AotCacheKey`, and `Precompiled::Component` verification.
    let comp = unsafe { Component::deserialize_file(engine, &proc_path) }
        .map_err(|e| AotError::Wasmtime(e.to_string()))?;
    comp.initialize_copy_on_write_image()
        .map_err(|e| AotError::Wasmtime(e.to_string()))?;

    let owned_fd: OwnedFd = file.into();
    Ok((comp, owned_fd))
}
