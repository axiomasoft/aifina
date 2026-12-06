//! Cross-platform 3-OS Sandbox Matrix (`ADR-002`) and Linux `bubblewrap` (`bwrap`) runner.
//!
//! Security Invariants:
//! - `#![forbid(unsafe_code)]`
//! - **CRITICAL `bwrap` TRAP (`ADR-002`)**: every Linux `bwrap` invocation MUST include BOTH
//!   `--unshare-net` AND `--tmpfs /run` (omitting `--tmpfs /run` leaves host Unix domain sockets
//!   like `docker.sock` or PostgreSQL reachable even with network namespaces unshared!).
//! - Zero `sh -c`: argv is strictly constructed as `Vec<OsString>`.
//! - Real isolated worker subprocess execution (`run_isolated_parser_worker`) for untrusted
//!   `.xlsx`, `.afmig`, 1C containers, and XML payloads (NEVER parsed in-process in Axum!).
//! - 3-OS Sandbox Matrix:
//!   1. `third_party_wasm` (`wasmtime 29.0` WASI 0.2 Component Model) — identical across Linux,
//!      Windows, and macOS.
//!   2. `bwrap` kernel process sandbox — strictly Linux-only; third-party RegHub process
//!      connectors fail-closed on Windows and macOS.
//!   3. Local native parser worker isolation: `bwrap` on Linux, `sandbox-exec` on macOS,
//!      and fail-closed on Windows until a verified native Win32 `JobObject + AppContainer`
//!      implementation is present (never trusts an unverified env-var runner).

use std::collections::hash_map::RandomState;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::worker::{WorkerResponseEnvelope, encode_worker_frame};

static WORKER_TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Mandatory base `bwrap` arguments enforced on every Linux sandboxed execution (`ADR-002`).
pub const BWRAP_MANDATORY_ARGS: &[&str] = &[
    "--die-with-parent",
    "--new-session",
    "--unshare-all",
    "--unshare-net",
    "--cap-drop",
    "ALL",
    "--ro-bind",
    "/usr",
    "/usr",
    "--ro-bind",
    "/lib",
    "/lib",
    "--ro-bind-try",
    "/lib64",
    "/lib64",
    "--tmpfs",
    "/tmp",
    "--tmpfs",
    "/run",
];

/// Errors produced while validating or executing OS-level sandboxes.
#[derive(Debug, Error)]
pub enum SandboxError {
    /// Hardened `bwrap` argv invariant violated (e.g., missing `--unshare-net` or `--tmpfs /run`).
    #[error("sandbox argv policy violation: {0}")]
    PolicyViolation(String),

    /// Third-party RegHub process connectors or native OS worker isolation unavailable (fail-closed).
    #[error("OS process sandbox unavailable (fail-closed): {0}")]
    ProcessSandboxUnavailableFailClosed(String),

    /// `bwrap` or isolated worker binary missing or failed to spawn.
    #[error("failed to execute isolated sandbox worker: {0}")]
    SpawnFailed(String),
}

/// Target operating system in the canonical 3-OS Sandbox Matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SandboxOsKind {
    /// Cloud SaaS, Linux On-Prem, Linux Desktop (`bwrap` + `wasmtime`).
    Linux,
    /// Windows On-Prem / Desktop (`JobObject + AppContainer` + `wasmtime`, RegHub process connectors fail-closed).
    Windows,
    /// macOS Desktop (`sandbox-exec (deny network*)` + `wasmtime`, RegHub process connectors fail-closed).
    Macos,
}

impl SandboxOsKind {
    /// Returns the compile-time host OS classification.
    #[must_use]
    pub const fn current() -> Self {
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::Macos
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        {
            Self::Linux
        }
    }
}

/// Declarative Windows native parser worker sandbox profile (`JobObject + AppContainer`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsJobObjectProfile {
    /// Whether a verified native Win32 `JobObject + AppContainer` runner is implemented in this build.
    pub implemented: bool,
    /// Runtime enforcement status (`"fail_closed_unimplemented"` when native Win32 runner is absent).
    pub enforcement_status: String,
    /// Required JobObject limit flags for any future native Win32 parser worker implementation.
    pub job_object_limits: Vec<String>,
    /// Required token / container isolation level.
    pub token_isolation: String,
    /// Network access policy (`"deny_all"`).
    pub network_policy: String,
    /// Third-party RegHub process connector status (`"disabled_fail_closed"`).
    pub reghub_process_connectors: String,
}

/// Declarative macOS native parser worker sandbox profile (`sandbox-exec`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacosSandboxExecProfile {
    /// SBPL policy string enforcing `(deny default)` and `(deny network*)`.
    pub sbpl_policy: String,
    /// Third-party RegHub process connector status (`"disabled_fail_closed"`).
    pub reghub_process_connectors: String,
}

/// Canonical 3-OS Sandbox Matrix returned in `GET /readyz`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxMatrixReport {
    /// Active host operating system.
    pub active_os: SandboxOsKind,
    /// Cross-platform `wasmtime 29.0` WASI 0.2 Component Model sandbox status.
    pub third_party_wasm: String,
    /// Linux `bwrap` mandatory arguments (`--unshare-net`, `--tmpfs /run`, etc.).
    pub linux_bwrap_mandatory_args: Vec<String>,
    /// Whether third-party RegHub process connectors are enabled (Linux + healthy `bwrap` only).
    pub reghub_process_connectors_enabled: bool,
    /// Windows native parser worker isolation specification.
    pub windows_native_worker: WindowsJobObjectProfile,
    /// macOS native parser worker isolation specification.
    pub macos_native_worker: MacosSandboxExecProfile,
}

/// `StartupPreflight` verdict exposed by `GET /readyz`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupPreflightReport {
    /// True ONLY when BOTH the WASM sandbox AND the active OS parser-worker sandbox passed live probes.
    pub ready: bool,
    /// True when `aifina-wasm-host` initialized cleanly.
    pub wasm_sandbox_ok: bool,
    /// True when Linux `bwrap` + worker probe passed (`--unshare-net` + `--tmpfs /run` active).
    pub bwrap_probe_ok: bool,
    /// True when the active OS native parser-worker sandbox probe passed (Linux `bwrap` or macOS `sandbox-exec`; Windows fails closed).
    pub native_worker_probe_ok: bool,
    /// Active isolation mode label (`"linux-bwrap"`, `"macos-sandbox-exec"`, or `"unavailable"`).
    pub active_parser_sandbox_mode: String,
    /// Human-readable diagnostic summary.
    pub diagnostic: String,
    /// Canonical 3-OS Sandbox Matrix.
    pub sandbox_matrix: SandboxMatrixReport,
}

/// Output captured from a `bwrap` sandboxed process invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BwrapCommandOutput {
    /// Process exit code (`None` if terminated by signal).
    pub exit_code: Option<i32>,
    /// Captured stdout bytes.
    pub stdout: Vec<u8>,
    /// Captured stderr bytes.
    pub stderr: Vec<u8>,
    /// Exact hardened argv executed (excluding the `bwrap` executable path itself).
    pub executed_argv: Vec<OsString>,
}

/// Bind mount specification (`host_path` -> `sandbox_path`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxBindMount {
    /// Host path to mount.
    pub host_path: PathBuf,
    /// Destination path inside the sandbox.
    pub sandbox_path: String,
    /// If `true`, mounted read-only (`--ro-bind`), otherwise read-write (`--bind`).
    pub read_only: bool,
}

/// Outcome of executing an untrusted parser operation inside the OS process sandbox.
#[derive(Debug, Clone)]
pub struct IsolatedWorkerExecution {
    /// Decoded response envelope from the isolated worker subprocess.
    pub envelope: WorkerResponseEnvelope,
    /// Isolation mode used (`"linux-bwrap"` or `"macos-sandbox-exec"`).
    pub sandbox_mode: &'static str,
}

/// Builds the hardened `bwrap` argv array (excluding the `bwrap` executable path).
///
/// Guarantees:
/// - Includes every flag in `BWRAP_MANDATORY_ARGS`, including BOTH `--unshare-net` AND `--tmpfs /run`.
/// - Forbids binding host `/run` (which would undermine `--tmpfs /run`).
/// - Appends `--` before the command so guest arguments can never inject `bwrap` flags.
pub fn build_bwrap_argv(
    extra_binds: &[SandboxBindMount],
    program: &Path,
    args: &[OsString],
) -> Result<Vec<OsString>, SandboxError> {
    let mut argv: Vec<OsString> = BWRAP_MANDATORY_ARGS.iter().map(OsString::from).collect();

    if Path::new("/bin").exists() {
        argv.push(OsString::from("--ro-bind-try"));
        argv.push(OsString::from("/bin"));
        argv.push(OsString::from("/bin"));
    }

    for bind in extra_binds {
        let dst = bind.sandbox_path.trim();
        if dst == "/run" || dst.starts_with("/run/") {
            return Err(SandboxError::PolicyViolation(format!(
                "refusing to bind mount into protected tmpfs '{dst}': /run must remain isolated tmpfs"
            )));
        }
        argv.push(OsString::from(if bind.read_only {
            "--ro-bind"
        } else {
            "--bind"
        }));
        argv.push(bind.host_path.as_os_str().to_os_string());
        argv.push(OsString::from(dst));
    }

    argv.push(OsString::from("--"));
    argv.push(program.as_os_str().to_os_string());
    argv.extend(args.iter().cloned());

    assert_bwrap_argv_hardened(&argv)?;
    Ok(argv)
}

/// Verifies that a `bwrap` argv enforces all mandatory security invariants, specifically
/// `--unshare-net` AND `--tmpfs /run` (`ADR-002`).
pub fn assert_bwrap_argv_hardened(argv: &[OsString]) -> Result<(), SandboxError> {
    let as_strs: Vec<String> = argv
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();

    let required_flags = [
        "--die-with-parent",
        "--new-session",
        "--unshare-all",
        "--unshare-net",
    ];
    for flag in required_flags {
        if !as_strs.iter().any(|a| a == flag) {
            return Err(SandboxError::PolicyViolation(format!(
                "missing mandatory bwrap flag '{flag}'"
            )));
        }
    }

    let has_cap_drop_all = as_strs
        .windows(2)
        .any(|w| w[0] == "--cap-drop" && w[1] == "ALL");
    if !has_cap_drop_all {
        return Err(SandboxError::PolicyViolation(
            "missing mandatory '--cap-drop ALL'".to_owned(),
        ));
    }

    let has_tmpfs_tmp = as_strs
        .windows(2)
        .any(|w| w[0] == "--tmpfs" && w[1] == "/tmp");
    if !has_tmpfs_tmp {
        return Err(SandboxError::PolicyViolation(
            "missing mandatory '--tmpfs /tmp'".to_owned(),
        ));
    }

    let has_tmpfs_run = as_strs
        .windows(2)
        .any(|w| w[0] == "--tmpfs" && w[1] == "/run");
    if !has_tmpfs_run {
        return Err(SandboxError::PolicyViolation(
            "missing mandatory '--tmpfs /run' (host Unix sockets would remain exposed!)".to_owned(),
        ));
    }

    Ok(())
}

/// Executes a command inside Linux `bwrap` with mandatory `--unshare-net` and `--tmpfs /run`.
/// Fails closed on Windows and macOS.
pub fn run_in_bwrap(
    extra_binds: &[SandboxBindMount],
    program: &Path,
    args: &[OsString],
) -> Result<BwrapCommandOutput, SandboxError> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (extra_binds, program, args);
        return Err(SandboxError::ProcessSandboxUnavailableFailClosed(
            "bwrap is Linux-only; third-party process connectors are disabled fail-closed"
                .to_owned(),
        ));
    }

    #[cfg(target_os = "linux")]
    {
        let bwrap_bin = resolve_bwrap_binary().ok_or_else(|| {
            SandboxError::SpawnFailed("bwrap binary not found at /usr/bin/bwrap or PATH".to_owned())
        })?;
        let argv = build_bwrap_argv(extra_binds, program, args)?;
        let output = Command::new(&bwrap_bin)
            .args(&argv)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output()
            .map_err(|err| SandboxError::SpawnFailed(format!("{}: {err}", bwrap_bin.display())))?;

        Ok(BwrapCommandOutput {
            exit_code: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
            executed_argv: argv,
        })
    }
}

/// Resolves the `aifina-sidecar` executable path to use as the isolated `--sandbox-worker`.
#[must_use]
pub fn resolve_worker_binary() -> Option<PathBuf> {
    if let Some(env_path) = std::env::var_os("AIFINA_SIDECAR_WORKER_BIN") {
        let p = PathBuf::from(env_path);
        if p.is_file() {
            return Some(p);
        }
    }
    let bin_name = if cfg!(target_os = "windows") {
        "aifina-sidecar.exe"
    } else {
        "aifina-sidecar"
    };
    if let Ok(exe) = std::env::current_exe() {
        if exe
            .file_stem()
            .is_some_and(|s| s.eq_ignore_ascii_case("aifina-sidecar"))
        {
            return Some(exe);
        }
        if let Some(parent) = exe.parent() {
            let sibling = parent.join(bin_name);
            if sibling.is_file() {
                return Some(sibling);
            }
            if let Some(grandparent) = parent.parent() {
                let target_bin = grandparent.join(bin_name);
                if target_bin.is_file() {
                    return Some(target_bin);
                }
            }
        }
    }
    None
}

/// Privately staged input file inside an atomic `0o700` per-invocation staging directory.
///
/// Guarantees (CWE-377 / CWE-59 / CWE-379 defense):
/// - Unpredictable 128-bit random directory name (never PID+counter).
/// - Atomic `mkdir(..., 0700)` without recursion (fails if any path or symlink pre-exists).
/// - Atomic `O_CREAT | O_EXCL | O_NOFOLLOW` with mode `0600` (never overwrites, never follows
///   symlinks, and never exposes migration documents to other local users regardless of `umask`).
/// - Automatic cleanup of both file and staging directory on `Drop`.
#[derive(Debug)]
pub struct StagedWorkerInput {
    dir_path: PathBuf,
    file_path: PathBuf,
}

impl StagedWorkerInput {
    /// Returns the path to the `0o600` staged input payload file.
    #[must_use]
    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    /// Returns the path to the private `0o700` per-invocation staging directory.
    #[must_use]
    pub fn dir_path(&self) -> &Path {
        &self.dir_path
    }
}

impl Drop for StagedWorkerInput {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.file_path);
        let _ = fs::remove_dir(&self.dir_path);
    }
}

fn generate_random_staging_token() -> String {
    let mut hasher = blake3::Hasher::new();

    #[cfg(unix)]
    {
        let mut urandom_buf = [0u8; 32];
        if let Ok(mut f) = fs::File::open("/dev/urandom")
            && f.read_exact(&mut urandom_buf).is_ok()
        {
            hasher.update(&urandom_buf);
        }
    }

    let r1 = RandomState::new().build_hasher().finish();
    let r2 = RandomState::new().build_hasher().finish();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0u128, |d| d.as_nanos());
    let seq = WORKER_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);

    hasher.update(&r1.to_le_bytes());
    hasher.update(&r2.to_le_bytes());
    hasher.update(&nanos.to_le_bytes());
    hasher.update(&std::process::id().to_le_bytes());
    hasher.update(&seq.to_le_bytes());

    let digest = hasher.finalize();
    hex::encode(&digest.as_bytes()[..16])
}

/// Atomically creates and writes a `0o600` file at `file_path` using `O_CREAT | O_EXCL` (and
/// `O_NOFOLLOW` on Unix), refusing pre-existing files and symbolic links.
pub fn write_exclusive_private_file(file_path: &Path, bytes: &[u8]) -> Result<(), SandboxError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }

    let mut file = opts.open(file_path).map_err(|err| {
        SandboxError::SpawnFailed(format!(
            "failed to exclusively create private staging file '{}': {err}",
            file_path.display()
        ))
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|err| {
                SandboxError::SpawnFailed(format!(
                    "failed to enforce 0600 permissions on staging file '{}': {err}",
                    file_path.display()
                ))
            })?;
    }

    if let Err(err) = file.write_all(bytes).and_then(|()| file.flush()) {
        drop(file);
        let _ = fs::remove_file(file_path);
        return Err(SandboxError::SpawnFailed(format!(
            "failed to write private staging file '{}': {err}",
            file_path.display()
        )));
    }
    Ok(())
}

/// Stages an isolated worker input frame inside a fresh private `0o700` random directory under
/// `base_dir` with an exclusive `0o600` (`O_CREAT | O_EXCL | O_NOFOLLOW`) payload file.
pub fn stage_worker_input_file_in(
    base_dir: &Path,
    frame: &[u8],
) -> Result<StagedWorkerInput, SandboxError> {
    const MAX_ATTEMPTS: usize = 16;

    let mut created_dir: Option<PathBuf> = None;
    for _ in 0..MAX_ATTEMPTS {
        let token = generate_random_staging_token();
        let candidate = base_dir.join(format!("aifina-stage-{token}"));
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&candidate) {
            Ok(()) => {
                created_dir = Some(candidate);
                break;
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(SandboxError::SpawnFailed(format!(
                    "failed to create private staging directory in '{}': {err}",
                    base_dir.display()
                )));
            }
        }
    }

    let dir_path = created_dir.ok_or_else(|| {
        SandboxError::SpawnFailed(
            "failed to allocate unique private staging directory after 16 attempts".to_owned(),
        )
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::symlink_metadata(&dir_path).map_err(|err| {
            let _ = fs::remove_dir(&dir_path);
            SandboxError::SpawnFailed(format!(
                "failed to stat private staging directory '{}': {err}",
                dir_path.display()
            ))
        })?;
        if !meta.file_type().is_dir() || meta.file_type().is_symlink() {
            let _ = fs::remove_dir(&dir_path);
            return Err(SandboxError::PolicyViolation(format!(
                "staging directory '{}' is not a real directory",
                dir_path.display()
            )));
        }
        if let Err(err) = fs::set_permissions(&dir_path, fs::Permissions::from_mode(0o700)) {
            let _ = fs::remove_dir(&dir_path);
            return Err(SandboxError::SpawnFailed(format!(
                "failed to enforce 0700 permissions on staging directory '{}': {err}",
                dir_path.display()
            )));
        }
    }

    let file_path = dir_path.join("payload.bin");
    if let Err(err) = write_exclusive_private_file(&file_path, frame) {
        let _ = fs::remove_file(&file_path);
        let _ = fs::remove_dir(&dir_path);
        return Err(err);
    }

    Ok(StagedWorkerInput {
        dir_path,
        file_path,
    })
}

/// Executes an untrusted parser operation (`parse-calamine`, `unpack-1c`, `validate-xml-xsd`)
/// inside an OS-isolated worker subprocess (NEVER in-process in Axum!).
pub fn run_isolated_parser_worker(
    worker_bin_override: Option<&Path>,
    op: &str,
    meta_jcs: &[u8],
    payload_bytes: &[u8],
) -> Result<IsolatedWorkerExecution, SandboxError> {
    #[cfg(target_os = "windows")]
    {
        let _ = (worker_bin_override, op, meta_jcs, payload_bytes);
        return Err(SandboxError::ProcessSandboxUnavailableFailClosed(
            "Windows native parser sandbox (Win32 JobObject + AppContainer) is not implemented in this build; refusing to execute untrusted parser without verified OS isolation (fail-closed)"
                .to_owned(),
        ));
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = (worker_bin_override, op, meta_jcs, payload_bytes);
        return Err(SandboxError::ProcessSandboxUnavailableFailClosed(
            "unsupported host OS for isolated parser workers (fail-closed)".to_owned(),
        ));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let worker_bin = worker_bin_override
            .map(Path::to_path_buf)
            .or_else(resolve_worker_binary)
            .ok_or_else(|| {
                SandboxError::ProcessSandboxUnavailableFailClosed(
                    "aifina-sidecar worker binary not found; refusing to parse untrusted input in-process"
                        .to_owned(),
                )
            })?;
        if !worker_bin.is_file() {
            return Err(SandboxError::ProcessSandboxUnavailableFailClosed(format!(
                "aifina-sidecar worker binary '{}' does not exist",
                worker_bin.display()
            )));
        }

        let frame = encode_worker_frame(meta_jcs, payload_bytes);
        let staged = stage_worker_input_file_in(&std::env::temp_dir(), &frame)?;

        #[cfg(target_os = "linux")]
        {
            let worker_sandbox_path = "/aifina/worker";
            let input_sandbox_path = "/input/payload.bin";
            let binds = vec![
                SandboxBindMount {
                    host_path: worker_bin,
                    sandbox_path: worker_sandbox_path.to_owned(),
                    read_only: true,
                },
                SandboxBindMount {
                    host_path: staged.file_path().to_path_buf(),
                    sandbox_path: input_sandbox_path.to_owned(),
                    read_only: true,
                },
            ];
            let out = run_in_bwrap(
                &binds,
                Path::new(worker_sandbox_path),
                &[
                    OsString::from("--sandbox-worker"),
                    OsString::from(op),
                    OsString::from(input_sandbox_path),
                ],
            )?;
            if out.exit_code != Some(0) {
                return Err(SandboxError::SpawnFailed(format!(
                    "bwrap parser worker exited with {:?}: {}",
                    out.exit_code,
                    String::from_utf8_lossy(&out.stderr)
                )));
            }
            let env: WorkerResponseEnvelope =
                serde_json::from_slice(&out.stdout).map_err(|err| {
                    SandboxError::SpawnFailed(format!(
                        "bwrap parser worker emitted invalid JSON: {err}"
                    ))
                })?;
            Ok(IsolatedWorkerExecution {
                envelope: env,
                sandbox_mode: "linux-bwrap",
            })
        }

        #[cfg(target_os = "macos")]
        {
            let stage_dir_str = staged.dir_path().to_string_lossy().into_owned();
            let sbpl = build_macos_sandbox_exec_profile_for_worker(
                &stage_dir_str,
                &worker_bin.to_string_lossy(),
            );
            let output = Command::new("/usr/bin/sandbox-exec")
                .arg("-p")
                .arg(&sbpl)
                .arg(&worker_bin)
                .arg("--sandbox-worker")
                .arg(op)
                .arg(staged.file_path())
                .env_clear()
                .output()
                .map_err(|err| SandboxError::SpawnFailed(format!("sandbox-exec failed: {err}")))?;
            if !output.status.success() {
                return Err(SandboxError::SpawnFailed(format!(
                    "macOS sandbox-exec worker exited with {:?}: {}",
                    output.status.code(),
                    String::from_utf8_lossy(&output.stderr)
                )));
            }
            let env: WorkerResponseEnvelope =
                serde_json::from_slice(&output.stdout).map_err(|err| {
                    SandboxError::SpawnFailed(format!("macOS worker emitted invalid JSON: {err}"))
                })?;
            Ok(IsolatedWorkerExecution {
                envelope: env,
                sandbox_mode: "macos-sandbox-exec",
            })
        }
    }
}

/// Generates the macOS `sandbox-exec` SBPL profile enforcing `(deny default)` and `(deny network*)`
/// with read-only access strictly to `ro_input_dir`.
#[must_use]
pub fn build_macos_sandbox_exec_profile(ro_input_dir: &str) -> String {
    let escaped = ro_input_dir.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "(version 1)\n(deny default)\n(deny network*)\n(allow process-exec (subpath \"/usr/bin\"))\n(allow file-read* (subpath \"/usr/lib\") (subpath \"/System/Library\") (subpath \"{escaped}\"))\n"
    )
}

#[cfg(target_os = "macos")]
fn build_macos_sandbox_exec_profile_for_worker(ro_input_dir: &str, worker_bin: &str) -> String {
    let esc_dir = ro_input_dir.replace('\\', "\\\\").replace('"', "\\\"");
    let esc_bin = worker_bin.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "(version 1)\n(deny default)\n(deny network*)\n(allow process-exec (literal \"{esc_bin}\"))\n(allow file-read* (literal \"{esc_bin}\") (subpath \"/usr/lib\") (subpath \"/System/Library\") (subpath \"{esc_dir}\"))\n"
    )
}

/// Constructs the canonical 3-OS Sandbox Matrix description for diagnostics and `/readyz`.
#[must_use]
pub fn build_sandbox_matrix(bwrap_probe_ok: bool) -> SandboxMatrixReport {
    let active_os = SandboxOsKind::current();
    SandboxMatrixReport {
        active_os,
        third_party_wasm:
            "wasmtime 29.0 WASI 0.2 Component Model (cross-platform Linux/Windows/macOS, 0 WASI FS/sockets/clocks/random, fuel<=10M, RAM<=16MiB, epoch<=15ms)"
                .to_owned(),
        linux_bwrap_mandatory_args: BWRAP_MANDATORY_ARGS
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        reghub_process_connectors_enabled: matches!(active_os, SandboxOsKind::Linux)
            && bwrap_probe_ok,
        windows_native_worker: WindowsJobObjectProfile {
            implemented: false,
            enforcement_status: "fail_closed_unimplemented".to_owned(),
            job_object_limits: vec![
                "JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE".to_owned(),
                "JOB_OBJECT_LIMIT_ACTIVE_PROCESS".to_owned(),
                "JOB_OBJECT_LIMIT_PROCESS_MEMORY".to_owned(),
                "JOB_OBJECT_UILIMIT_ALL".to_owned(),
            ],
            token_isolation: "AppContainer / CreateRestrictedToken (required, fail-closed unimplemented)"
                .to_owned(),
            network_policy: "deny_all".to_owned(),
            reghub_process_connectors: "disabled_fail_closed".to_owned(),
        },
        macos_native_worker: MacosSandboxExecProfile {
            sbpl_policy: build_macos_sandbox_exec_profile("/tmp/aifina-ro-input"),
            reghub_process_connectors: "disabled_fail_closed".to_owned(),
        },
    }
}

/// Strictly parses and verifies the JSON `WorkerResponseEnvelope` returned by
/// `--sandbox-worker preflight-probe` on the given OS.
///
/// Guarantees (B1):
/// - Exit code `0` alone is NEVER sufficient to mark readiness.
/// - Windows unconditionally fails closed until a verified native Win32 `JobObject + AppContainer`
///   sandbox implementation exists.
/// - Linux requires `status_code == 0`, `body_json.ok == true`, AND `body_json.run_empty == true`.
/// - macOS requires `status_code == 0` AND `body_json.ok == true`.
pub fn verify_preflight_probe_output(
    os: SandboxOsKind,
    exit_code: Option<i32>,
    stdout: &[u8],
) -> Result<(), String> {
    if matches!(os, SandboxOsKind::Windows) {
        return Err(
            "Windows native parser sandbox (Win32 JobObject + AppContainer) is not implemented; failing closed"
                .to_owned(),
        );
    }
    if exit_code != Some(0) {
        return Err(format!("sandbox worker probe exited with {exit_code:?}"));
    }
    let env: WorkerResponseEnvelope = serde_json::from_slice(stdout)
        .map_err(|err| format!("sandbox worker probe emitted invalid JSON envelope: {err}"))?;
    if env.status_code != 0 {
        return Err(format!(
            "sandbox worker probe returned non-zero status_code {}",
            env.status_code
        ));
    }
    if env.body_json["ok"] != serde_json::Value::Bool(true) {
        return Err("sandbox worker probe did not confirm ok=true".to_owned());
    }
    if matches!(os, SandboxOsKind::Linux)
        && env.body_json["run_empty"] != serde_json::Value::Bool(true)
    {
        return Err(
            "Linux bwrap probe failed: /run was not verified empty inside sandbox".to_owned(),
        );
    }
    Ok(())
}

/// Runs `StartupPreflight` checks validating the WASM sandbox AND live OS parser-worker isolation.
#[must_use]
pub fn run_startup_preflight() -> StartupPreflightReport {
    run_startup_preflight_with_worker(None)
}

/// Runs `StartupPreflight` using an optional explicit worker binary path.
#[must_use]
pub fn run_startup_preflight_with_worker(
    worker_bin_override: Option<&Path>,
) -> StartupPreflightReport {
    let wasm_sandbox_ok = aifina_wasm_host::WasmHookSandbox::new().is_ok();

    #[cfg(target_os = "linux")]
    let (bwrap_probe_ok, native_worker_probe_ok, active_mode, diag) = {
        let worker_bin = worker_bin_override
            .map(Path::to_path_buf)
            .or_else(resolve_worker_binary);
        match worker_bin {
            Some(wb) if wb.is_file() => {
                let worker_sandbox_path = "/aifina/worker";
                let binds = vec![SandboxBindMount {
                    host_path: wb,
                    sandbox_path: worker_sandbox_path.to_owned(),
                    read_only: true,
                }];
                match run_in_bwrap(
                    &binds,
                    Path::new(worker_sandbox_path),
                    &[
                        OsString::from("--sandbox-worker"),
                        OsString::from("preflight-probe"),
                        OsString::from("/dev/null"),
                    ],
                ) {
                    Ok(out) => match verify_preflight_probe_output(
                        SandboxOsKind::Linux,
                        out.exit_code,
                        &out.stdout,
                    ) {
                        Ok(()) => (
                            true,
                            true,
                            "linux-bwrap".to_owned(),
                            "Linux bwrap + worker probe passed (--unshare-net + --tmpfs /run active and verified empty)"
                                .to_owned(),
                        ),
                        Err(reason) => (
                            false,
                            false,
                            "unavailable".to_owned(),
                            format!(
                                "{reason} (stderr: {})",
                                String::from_utf8_lossy(&out.stderr).trim()
                            ),
                        ),
                    },
                    Err(err) => (
                        false,
                        false,
                        "unavailable".to_owned(),
                        format!("Linux bwrap probe error: {err}"),
                    ),
                }
            }
            _ => (
                false,
                false,
                "unavailable".to_owned(),
                "Linux bwrap preflight failed: aifina-sidecar worker binary not resolvable (fail-closed)"
                    .to_owned(),
            ),
        }
    };

    #[cfg(target_os = "macos")]
    let (bwrap_probe_ok, native_worker_probe_ok, active_mode, diag) = {
        let worker_bin = worker_bin_override
            .map(Path::to_path_buf)
            .or_else(resolve_worker_binary);
        match worker_bin {
            Some(wb) if wb.is_file() => {
                let sbpl =
                    build_macos_sandbox_exec_profile_for_worker("/tmp", &wb.to_string_lossy());
                match Command::new("/usr/bin/sandbox-exec")
                    .arg("-p")
                    .arg(&sbpl)
                    .arg(&wb)
                    .arg("--sandbox-worker")
                    .arg("preflight-probe")
                    .arg("/dev/null")
                    .env_clear()
                    .output()
                {
                    Ok(out) => match verify_preflight_probe_output(
                        SandboxOsKind::Macos,
                        out.status.code(),
                        &out.stdout,
                    ) {
                        Ok(()) => (
                            false,
                            true,
                            "macos-sandbox-exec".to_owned(),
                            "macOS sandbox-exec worker probe passed ((deny default) (deny network*)); RegHub process connectors fail-closed"
                                .to_owned(),
                        ),
                        Err(reason) => (
                            false,
                            false,
                            "unavailable".to_owned(),
                            format!(
                                "macOS sandbox-exec probe failed: {reason} (stderr: {})",
                                String::from_utf8_lossy(&out.stderr).trim()
                            ),
                        ),
                    },
                    Err(err) => (
                        false,
                        false,
                        "unavailable".to_owned(),
                        format!("macOS sandbox-exec probe error: {err}"),
                    ),
                }
            }
            _ => (
                false,
                false,
                "unavailable".to_owned(),
                "macOS preflight failed: aifina-sidecar worker binary not resolvable".to_owned(),
            ),
        }
    };

    #[cfg(target_os = "windows")]
    let (bwrap_probe_ok, native_worker_probe_ok, active_mode, diag) = {
        let _ = worker_bin_override;
        (
            false,
            false,
            "unavailable".to_owned(),
            "Windows preflight fail-closed: native Win32 JobObject + AppContainer parser sandbox is not implemented (refusing to mark ready without verified OS isolation)"
                .to_owned(),
        )
    };

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let (bwrap_probe_ok, native_worker_probe_ok, active_mode, diag) = {
        let _ = worker_bin_override;
        (
            false,
            false,
            "unavailable".to_owned(),
            "Unsupported host OS: native parser sandbox unavailable (fail-closed)".to_owned(),
        )
    };

    let matrix = build_sandbox_matrix(bwrap_probe_ok);
    let ready = wasm_sandbox_ok && native_worker_probe_ok;

    StartupPreflightReport {
        ready,
        wasm_sandbox_ok,
        bwrap_probe_ok,
        native_worker_probe_ok,
        active_parser_sandbox_mode: active_mode,
        diagnostic: diag,
        sandbox_matrix: matrix,
    }
}

#[cfg(target_os = "linux")]
fn resolve_bwrap_binary() -> Option<PathBuf> {
    let canonical = PathBuf::from("/usr/bin/bwrap");
    if canonical.is_file() {
        return Some(canonical);
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join("bwrap");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
