//! Local signed-command listener for the portal.
#![forbid(unsafe_code)]
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let dir = std::env::var("AXIOMA_HOST_DIR")?;
    let router = aifina_host_deployer::router(
        std::path::Path::new(&dir),
        &std::env::var("AXIOMA_HOST_CP_DSN")?,
    )
    .await?;
    let socket = std::env::var("AXIOMA_HOST_SOCKET")?;
    use std::os::unix::fs::FileTypeExt;
    if std::fs::symlink_metadata(&socket).is_ok_and(|m| m.file_type().is_socket()) {
        std::fs::remove_file(&socket)?;
    }
    let listener = tokio::net::UnixListener::bind(socket)?;
    axum::serve(listener, router).await?;
    Ok(())
}
