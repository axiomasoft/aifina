//! Stateless Cloud & On-Prem Rust compute sidecar (`Axum 0.8 + CatchPanicLayer + 3-OS Sandbox Matrix`).
//!
//! Enforces `#![forbid(unsafe_code)]`, cross-platform local IPC (Unix Domain Socket on Linux/macOS,
//! authenticated loopback TCP / Windows Named Pipe), and 100% parity with `aifina-ffi`.

#![forbid(unsafe_code)]

pub mod bwrap_runner;
pub mod routes;

use std::net::SocketAddr;
use std::path::Path;

use tokio::net::TcpListener;
#[cfg(unix)]
use tokio::net::UnixListener;

pub use bwrap_runner::{
    BWRAP_MANDATORY_ARGS, BwrapCommandOutput, MacosSandboxExecProfile, SandboxBindMount,
    SandboxError, SandboxMatrixReport, SandboxOsKind, StartupPreflightReport,
    WindowsJobObjectProfile, assert_bwrap_argv_hardened, build_bwrap_argv,
    build_macos_sandbox_exec_profile, build_sandbox_matrix, run_in_bwrap, run_startup_preflight,
};
pub use routes::{AIFINA_STATUS_HEADER, SidecarState, build_router, build_router_with_routes};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-sidecar";

/// Default Unix domain socket path on Linux/macOS (`ADR-002`).
pub const DEFAULT_UNIX_SOCKET_PATH: &str = "/run/aifina/sidecar.sock";

/// Default Windows Named Pipe path (`ADR-002`).
pub const DEFAULT_WINDOWS_NAMED_PIPE: &str = r"\\.\pipe\aifina-sidecar";

/// Serves `aifina-sidecar` over loopback TCP (returns bound `SocketAddr` via callback or serves until shutdown).
pub async fn serve_tcp(addr: SocketAddr, state: SidecarState) -> std::io::Result<()> {
    let listener = TcpListener::bind(addr).await?;
    let local_addr = listener.local_addr()?;
    println!("AIFINA_SIDECAR_READY tcp={local_addr}");
    axum::serve(listener, build_router(state)).await
}

/// Serves `aifina-sidecar` over a Unix Domain Socket (Linux / macOS).
#[cfg(unix)]
pub async fn serve_uds(socket_path: &Path, state: SidecarState) -> std::io::Result<()> {
    if socket_path.exists() {
        let _ = std::fs::remove_file(socket_path);
    }
    if let Some(parent) = socket_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let listener = UnixListener::bind(socket_path)?;
    println!("AIFINA_SIDECAR_READY uds={}", socket_path.display());
    axum::serve(listener, build_router(state)).await
}
