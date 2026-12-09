//! Length-bounded JCS frames on the licensed local inference socket.
#[cfg(target_os = "linux")]
pub(crate) async fn exchange(uid: u32, bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        unix_exchange(std::path::Path::new("/run/aifina/llm.sock"), uid, bytes),
    )
    .await?
}
#[cfg(not(target_os = "linux"))]
pub(crate) async fn exchange(_: u32, _: &[u8]) -> std::io::Result<Vec<u8>> {
    Err(std::io::ErrorKind::Unsupported.into())
}
#[cfg(target_os = "linux")]
async fn unix_exchange(path: &std::path::Path, uid: u32, bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    use std::{
        io::{Error, ErrorKind},
        os::unix::fs::{FileTypeExt, MetadataExt},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixStream,
    };
    let meta = tokio::fs::symlink_metadata(path).await?;
    if !meta.file_type().is_socket() || meta.mode() & 0o7777 != 0o600 || meta.uid() != uid {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let mut socket = UnixStream::connect(path).await?;
    if socket.peer_cred()?.uid() != uid {
        return Err(ErrorKind::PermissionDenied.into());
    }
    socket
        .write_u32(u32::try_from(bytes.len()).map_err(Error::other)?)
        .await?;
    socket.write_all(bytes).await?;
    let len = socket.read_u32().await? as usize;
    if len > 1024 * 1024 {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut reply = vec![0; len];
    socket.read_exact(&mut reply).await?;
    Ok(reply)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn assistant_metering_checks_unix_peer_before_send() -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let airgap = super::assistant_provider::AssistantHost::from_config(
        br#"{"mode":"airgap","peer_uid":1000}"#,
        |_| unreachable!(),
    )
    .map_err(std::io::Error::other)?;
    assert_eq!(airgap.select("cloud").err().map(|p| p.status), Some(403));
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("llm.sock");
    let listener = tokio::net::UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    let uid = path.metadata()?.uid();
    assert_eq!(
        unix_exchange(&path, uid.wrapping_add(1), b"x")
            .await
            .err()
            .map(|e| e.kind()),
        Some(std::io::ErrorKind::PermissionDenied)
    );
    let server = async {
        let (mut peer, _) = listener.accept().await?;
        assert_eq!(peer.read_u32().await?, 1);
        assert_eq!(peer.read_u8().await?, b'x');
        peer.write_u32(2).await?;
        peer.write_all(b"{}").await
    };
    let (reply, ()) = tokio::try_join!(unix_exchange(&path, uid, b"x"), server)?;
    assert_eq!(reply, b"{}");
    Ok(())
}
