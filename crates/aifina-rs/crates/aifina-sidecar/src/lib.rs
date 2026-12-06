//! Stateless Cloud & On-Prem Rust compute sidecar (`Axum 0.8 + HTTP/2 + CatchPanicLayer + 3-OS Sandbox Matrix`).
//!
//! Enforces `#![forbid(unsafe_code)]`, cross-platform local IPC (Unix Domain Socket on Linux/macOS
//! with safe stale-socket verification, strictly loopback + Bearer-authenticated TCP on Windows
//! On-Prem), isolated parser worker subprocesses (`bwrap` / `sandbox-exec`), and 100% parity with
//! `aifina-ffi`.

#![forbid(unsafe_code)]

pub mod bwrap_runner;
pub mod routes;
pub mod worker;

use std::io;
use std::net::SocketAddr;
use std::path::Path;

use tokio::net::TcpListener;
#[cfg(unix)]
use tokio::net::UnixListener;

pub use bwrap_runner::{
    BWRAP_MANDATORY_ARGS, BwrapCommandOutput, IsolatedWorkerExecution, MacosSandboxExecProfile,
    SandboxBindMount, SandboxError, SandboxMatrixReport, SandboxOsKind, StagedWorkerInput,
    StartupPreflightReport, WindowsJobObjectProfile, assert_bwrap_argv_hardened, build_bwrap_argv,
    build_macos_sandbox_exec_profile, build_sandbox_matrix, resolve_worker_binary, run_in_bwrap,
    run_isolated_parser_worker, run_startup_preflight, run_startup_preflight_with_worker,
    stage_worker_input_file_in, verify_preflight_probe_output, write_exclusive_private_file,
};
pub use routes::{
    AIFINA_FRAMED_BINARY_CONTENT_TYPE, AIFINA_SANDBOX_MODE_HEADER, AIFINA_STATUS_HEADER,
    AIFINA_XLSX_FRAMED_STREAM_CONTENT_TYPE, SidecarState, build_router, build_router_with_routes,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-sidecar";

/// Default Unix domain socket path on Linux/macOS (`ADR-002`).
pub const DEFAULT_UNIX_SOCKET_PATH: &str = "/run/aifina/sidecar.sock";

/// Default Windows Named Pipe path (`ADR-002`).
pub const DEFAULT_WINDOWS_NAMED_PIPE: &str = r"\\.\pipe\aifina-sidecar";

/// Validates TCP bind invariants (M1): strictly loopback (`127.0.0.1` / `::1`) AND non-empty
/// Bearer authentication token are mandatory before binding any TCP socket.
pub fn validate_tcp_bind_policy(addr: SocketAddr, state: &SidecarState) -> io::Result<()> {
    if !addr.ip().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "refusing to bind non-loopback TCP address '{addr}': aifina-sidecar TCP transport strictly requires a loopback IP (127.0.0.1 or ::1)"
            ),
        ));
    }
    let has_token = state
        .bearer_token
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty());
    if !has_token {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing to start aifina-sidecar TCP transport without a non-empty Bearer auth token (--auth-token / AIFINA_SIDECAR_AUTH_TOKEN)",
        ));
    }
    Ok(())
}

/// Serves `aifina-sidecar` over strictly loopback, Bearer-authenticated TCP (HTTP/1.1 + HTTP/2).
pub async fn serve_tcp(addr: SocketAddr, mut state: SidecarState) -> io::Result<()> {
    validate_tcp_bind_policy(addr, &state)?;
    state.require_bearer_auth = true;
    let listener = TcpListener::bind(addr).await?;
    let local_addr = listener.local_addr()?;
    println!("AIFINA_SIDECAR_READY tcp={local_addr}");
    axum::serve(listener, build_router(state)).await
}

/// Safely prepares a Unix Domain Socket path before binding (M17):
/// - NEVER removes regular files, directories, symlinks, or FIFOs (`AlreadyExists`).
/// - NEVER removes a live socket owned by an active listener (`AddrInUse`).
/// - Removes ONLY a verified stale Unix socket (`ConnectionRefused`).
#[cfg(unix)]
pub fn prepare_uds_socket_path(socket_path: &Path) -> io::Result<()> {
    use std::os::unix::fs::FileTypeExt;
    use std::os::unix::net::UnixStream;

    match std::fs::symlink_metadata(socket_path) {
        Ok(meta) => {
            if !meta.file_type().is_socket() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "refusing to remove non-socket path '{}' when binding UDS sidecar",
                        socket_path.display()
                    ),
                ));
            }
            // Probe whether an active sidecar process is already listening on this socket.
            match UnixStream::connect(socket_path) {
                Ok(_active_stream) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        format!(
                            "Unix domain socket '{}' is actively in use by another process",
                            socket_path.display()
                        ),
                    ));
                }
                Err(err) if err.kind() == io::ErrorKind::ConnectionRefused => {
                    // Confirmed stale orphaned socket file; safe to unlink.
                    std::fs::remove_file(socket_path)?;
                }
                Err(err) => {
                    return Err(err);
                }
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    if let Some(parent) = socket_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}

/// Serves `aifina-sidecar` over a Unix Domain Socket (HTTP/2 + HTTP/1.1, Linux / macOS).
#[cfg(unix)]
pub async fn serve_uds(socket_path: &Path, state: SidecarState) -> io::Result<()> {
    prepare_uds_socket_path(socket_path)?;
    let listener = UnixListener::bind(socket_path)?;
    println!("AIFINA_SIDECAR_READY uds={}", socket_path.display());
    axum::serve(listener, build_router(state)).await
}
