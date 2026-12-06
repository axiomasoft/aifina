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
//!      and verified `JobObject + AppContainer` runner on Windows (fail-closed if unverified).

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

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
    /// JobObject limit flags enforced on native parser workers.
    pub job_object_limits: Vec<String>,
    /// Token / container isolation level.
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
    /// True when the active OS native parser-worker sandbox probe passed (Linux `bwrap`, macOS `sandbox-exec`, Windows verified runner).
    pub native_worker_probe_ok: bool,
    /// Active isolation mode label (`"linux-bwrap"`, `"macos-sandbox-exec"`, `"windows-job-object"`, or `"unavailable"`).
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
    /// Isolation mode used (`"linux-bwrap"`, `"macos-sandbox-exec"`, `"windows-job-object"`).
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

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Executes an untrusted parser operation (`parse-calamine`, `unpack-1c`, `validate-xml-xsd`)
/// inside an OS-isolated worker subprocess (NEVER in-process in Axum!).
pub fn run_isolated_parser_worker(
    worker_bin_override: Option<&Path>,
    op: &str,
    meta_jcs: &[u8],
    payload_bytes: &[u8],
) -> Result<IsolatedWorkerExecution, SandboxError> {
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
    let seq = WORKER_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = std::env::temp_dir().join(format!(
        "aifina_worker_in_{}_{}.bin",
        std::process::id(),
        seq
    ));
    fs::write(&tmp_path, &frame).map_err(|err| {
        SandboxError::SpawnFailed(format!(
            "failed to stage isolated worker input '{}': {err}",
            tmp_path.display()
        ))
    })?;
    let _cleanup = TempFileGuard(tmp_path.clone());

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
                host_path: tmp_path,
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
        let env: WorkerResponseEnvelope = serde_json::from_slice(&out.stdout).map_err(|err| {
            SandboxError::SpawnFailed(format!("bwrap parser worker emitted invalid JSON: {err}"))
        })?;
        Ok(IsolatedWorkerExecution {
            envelope: env,
            sandbox_mode: "linux-bwrap",
        })
    }

    #[cfg(target_os = "macos")]
    {
        let parent_dir = tmp_path
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/tmp".to_owned());
        let sbpl =
            build_macos_sandbox_exec_profile_for_worker(&parent_dir, &worker_bin.to_string_lossy());
        let output = Command::new("/usr/bin/sandbox-exec")
            .arg("-p")
            .arg(&sbpl)
            .arg(&worker_bin)
            .arg("--sandbox-worker")
            .arg(op)
            .arg(&tmp_path)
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

    #[cfg(target_os = "windows")]
    {
        let runner = std::env::var_os("AIFINA_WINDOWS_SANDBOX_RUNNER")
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .ok_or_else(|| {
                SandboxError::ProcessSandboxUnavailableFailClosed(
                    "Windows JobObject+AppContainer runner (AIFINA_WINDOWS_SANDBOX_RUNNER) not configured; failing closed"
                        .to_owned(),
                )
            })?;
        let output = Command::new(&runner)
            .arg("--")
            .arg(&worker_bin)
            .arg("--sandbox-worker")
            .arg(op)
            .arg(&tmp_path)
            .env_clear()
            .output()
            .map_err(|err| {
                SandboxError::SpawnFailed(format!("Windows sandbox runner failed: {err}"))
            })?;
        if !output.status.success() {
            return Err(SandboxError::SpawnFailed(format!(
                "Windows sandbox worker exited with {:?}: {}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        let env: WorkerResponseEnvelope =
            serde_json::from_slice(&output.stdout).map_err(|err| {
                SandboxError::SpawnFailed(format!("Windows worker emitted invalid JSON: {err}"))
            })?;
        Ok(IsolatedWorkerExecution {
            envelope: env,
            sandbox_mode: "windows-job-object",
        })
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = (op, worker_bin);
        Err(SandboxError::ProcessSandboxUnavailableFailClosed(
            "unsupported host OS for isolated parser workers".to_owned(),
        ))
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
            job_object_limits: vec![
                "JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE".to_owned(),
                "JOB_OBJECT_LIMIT_ACTIVE_PROCESS".to_owned(),
                "JOB_OBJECT_LIMIT_PROCESS_MEMORY".to_owned(),
                "JOB_OBJECT_UILIMIT_ALL".to_owned(),
            ],
            token_isolation: "AppContainer / CreateRestrictedToken".to_owned(),
            network_policy: "deny_all".to_owned(),
            reghub_process_connectors: "disabled_fail_closed".to_owned(),
        },
        macos_native_worker: MacosSandboxExecProfile {
            sbpl_policy: build_macos_sandbox_exec_profile("/tmp/aifina-ro-input"),
            reghub_process_connectors: "disabled_fail_closed".to_owned(),
        },
    }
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
                    Ok(out) if out.exit_code == Some(0) => {
                        let verified = serde_json::from_slice::<WorkerResponseEnvelope>(&out.stdout)
                            .ok()
                            .is_some_and(|env| {
                                env.status_code == 0
                                    && env.body_json["ok"] == serde_json::Value::Bool(true)
                                    && env.body_json["run_empty"] == serde_json::Value::Bool(true)
                            });
                        if verified {
                            (
                                true,
                                true,
                                "linux-bwrap".to_owned(),
                                "Linux bwrap + worker probe passed (--unshare-net + --tmpfs /run active and verified empty)"
                                    .to_owned(),
                            )
                        } else {
                            (
                                false,
                                false,
                                "unavailable".to_owned(),
                                "Linux bwrap probe failed: /run was not verified empty inside sandbox"
                                    .to_owned(),
                            )
                        }
                    }
                    Ok(out) => (
                        false,
                        false,
                        "unavailable".to_owned(),
                        format!(
                            "Linux bwrap worker probe failed with exit_code={:?}: {}",
                            out.exit_code,
                            String::from_utf8_lossy(&out.stderr)
                        ),
                    ),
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
                    Ok(out) if out.status.success() => (
                        false,
                        true,
                        "macos-sandbox-exec".to_owned(),
                        "macOS sandbox-exec worker probe passed ((deny default) (deny network*)); RegHub process connectors fail-closed"
                            .to_owned(),
                    ),
                    Ok(out) => (
                        false,
                        false,
                        "unavailable".to_owned(),
                        format!(
                            "macOS sandbox-exec probe failed with exit_code={:?}",
                            out.status.code()
                        ),
                    ),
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
        let worker_bin = worker_bin_override
            .map(Path::to_path_buf)
            .or_else(resolve_worker_binary);
        let runner = std::env::var_os("AIFINA_WINDOWS_SANDBOX_RUNNER")
            .map(PathBuf::from)
            .filter(|p| p.is_file());
        match (worker_bin, runner) {
            (Some(wb), Some(rn)) if wb.is_file() => match Command::new(&rn)
                .arg("--")
                .arg(&wb)
                .arg("--sandbox-worker")
                .arg("preflight-probe")
                .arg("NUL")
                .env_clear()
                .output()
            {
                Ok(out) if out.status.success() => (
                    false,
                    true,
                    "windows-job-object".to_owned(),
                    "Windows JobObject+AppContainer worker probe passed; RegHub process connectors fail-closed"
                        .to_owned(),
                ),
                _ => (
                    false,
                    false,
                    "unavailable".to_owned(),
                    "Windows JobObject+AppContainer worker probe failed (fail-closed)".to_owned(),
                ),
            },
            _ => (
                false,
                false,
                "unavailable".to_owned(),
                "Windows preflight fail-closed: AIFINA_WINDOWS_SANDBOX_RUNNER not configured/verified"
                    .to_owned(),
            ),
        }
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
