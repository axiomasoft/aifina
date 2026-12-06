//! Cross-platform 3-OS Sandbox Matrix (`ADR-002`) and Linux `bubblewrap` (`bwrap`) runner.
//!
//! Security Invariants:
//! - `#![forbid(unsafe_code)]`
//! - **CRITICAL `bwrap` TRAP (`ADR-002`)**: every Linux `bwrap` invocation MUST include BOTH
//!   `--unshare-net` AND `--tmpfs /run` (omitting `--tmpfs /run` leaves host Unix domain sockets
//!   like `docker.sock` or PostgreSQL reachable even with network namespaces unshared!).
//! - Zero `sh -c`: argv is strictly constructed as `Vec<OsString>`.
//! - 3-OS Sandbox Matrix:
//!   1. `third_party_wasm` (`wasmtime 29.0` WASI 0.2 Component Model) — identical across Linux,
//!      Windows, and macOS.
//!   2. `bwrap` kernel process sandbox — strictly Linux-only; third-party RegHub process
//!      connectors fail-closed on Windows and macOS.
//!   3. Local native parser worker isolation: `bwrap` on Linux, `JobObject + AppContainer` on
//!      Windows, and `sandbox-exec ((deny default) (deny network*))` on macOS.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use thiserror::Error;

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

    /// Third-party RegHub process connectors are fail-closed outside Linux `bwrap`.
    #[error("RegHub process sandbox unavailable (fail-closed on non-Linux OS): {0}")]
    ProcessSandboxUnavailableFailClosed(String),

    /// `bwrap` binary missing or failed to spawn.
    #[error("failed to execute bwrap: {0}")]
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
    /// True when the sidecar is ready to serve requests under its OS sandbox matrix.
    pub ready: bool,
    /// True when `aifina-wasm-host` initialized cleanly.
    pub wasm_sandbox_ok: bool,
    /// True when Linux `bwrap` probe passed (`--unshare-net` + `--tmpfs /run`).
    pub bwrap_probe_ok: bool,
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

    // Provide minimal `/bin` symlink or bind on systems where `/bin` is separate from `/usr/bin`.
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

/// Generates the macOS `sandbox-exec` SBPL profile enforcing `(deny default)` and `(deny network*)`
/// with read-only access strictly to `ro_input_dir`.
#[must_use]
pub fn build_macos_sandbox_exec_profile(ro_input_dir: &str) -> String {
    let escaped = ro_input_dir.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "(version 1)\n(deny default)\n(deny network*)\n(allow process-exec (subpath \"/usr/bin\"))\n(allow file-read* (subpath \"/usr/lib\") (subpath \"/System/Library\") (subpath \"{escaped}\"))\n"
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

/// Runs `StartupPreflight` checks validating the WASM sandbox and OS process sandbox.
#[must_use]
pub fn run_startup_preflight() -> StartupPreflightReport {
    let wasm_sandbox_ok = aifina_wasm_host::WasmHookSandbox::new().is_ok();

    #[cfg(target_os = "linux")]
    let (bwrap_probe_ok, bwrap_diag) = match run_in_bwrap(&[], Path::new("/usr/bin/true"), &[]) {
        Ok(out) if out.exit_code == Some(0) => (
            true,
            "Linux bwrap probe passed (--unshare-net + --tmpfs /run active)".to_owned(),
        ),
        Ok(out) => (
            false,
            format!(
                "Linux bwrap probe failed with exit_code={:?}: {}",
                out.exit_code,
                String::from_utf8_lossy(&out.stderr)
            ),
        ),
        Err(err) => (false, format!("Linux bwrap probe error: {err}")),
    };

    #[cfg(not(target_os = "linux"))]
    let (bwrap_probe_ok, bwrap_diag) = (
        false,
        "non-Linux host: bwrap disabled fail-closed for RegHub process connectors; native OS worker isolation + third_party_wasm active".to_owned(),
    );

    let matrix = build_sandbox_matrix(bwrap_probe_ok);
    #[cfg(target_os = "linux")]
    let ready = wasm_sandbox_ok && bwrap_probe_ok;
    #[cfg(not(target_os = "linux"))]
    let ready = wasm_sandbox_ok;

    StartupPreflightReport {
        ready,
        wasm_sandbox_ok,
        bwrap_probe_ok,
        diagnostic: bwrap_diag,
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
