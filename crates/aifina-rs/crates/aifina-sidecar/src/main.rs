//! CLI entrypoint for `aifina-sidecar` (`Axum 0.8` over UDS or loopback TCP).

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::path::PathBuf;

use aifina_sidecar::{SidecarState, serve_tcp};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .json()
        .init();

    let mut args = std::env::args().skip(1);
    let mut uds_path: Option<PathBuf> = std::env::var_os("AIFINA_SIDECAR_UDS").map(PathBuf::from);
    let mut tcp_bind: Option<String> = std::env::var("AIFINA_SIDECAR_BIND").ok();
    let mut auth_token: Option<String> = std::env::var("AIFINA_SIDECAR_AUTH_TOKEN").ok();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--uds" => {
                if let Some(val) = args.next() {
                    uds_path = Some(PathBuf::from(val));
                }
            }
            "--bind" => {
                if let Some(val) = args.next() {
                    tcp_bind = Some(val);
                }
            }
            "--auth-token" => {
                if let Some(val) = args.next() {
                    auth_token = Some(val);
                }
            }
            _ => {}
        }
    }

    let state = SidecarState::new(auth_token);

    #[cfg(unix)]
    if let Some(path) = uds_path {
        aifina_sidecar::serve_uds(&path, state).await?;
        return Ok(());
    }
    #[cfg(not(unix))]
    let _ = uds_path;

    let bind_str = tcp_bind.unwrap_or_else(|| "127.0.0.1:8088".to_owned());
    let addr: SocketAddr = bind_str.parse()?;
    serve_tcp(addr, state).await?;
    Ok(())
}
