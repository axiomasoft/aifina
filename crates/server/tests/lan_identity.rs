//! Installation creates a stable identity outside PostgreSQL.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::process::Command;

#[test]
fn identity_survives_reinstallation() -> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let init = || {
        Command::new(env!("CARGO_BIN_EXE_aifina-server"))
            .env("AIFINA_LAN_HOME", home.path())
            .arg("--lan-identity")
            .output()
    };
    let first = init()?;
    assert!(first.status.success());
    let public = STANDARD.decode(std::str::from_utf8(&first.stdout)?.trim())?;
    assert_eq!(public.len(), 32);
    let second = init()?;
    assert!(second.status.success());
    assert_eq!(second.stdout, first.stdout);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for key in ["identity", "sessions", "authority", "assertion"] {
            assert_eq!(
                home.path().join(key).metadata()?.permissions().mode() & 0o077,
                0
            );
        }
    }
    Ok(())
}
