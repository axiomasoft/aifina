//! Office host configuration and private state, outside PGDATA.
mod authority_adapter;
mod managed_pg19;
mod pairing;
mod tls_spki_binding;

pub(crate) use authority_adapter::LocalLanAuthorityAdapter;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{
    io::Write,
    path::{Path, PathBuf},
};
pub(crate) use tls_spki_binding::TlsListener;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) fn home() -> Option<PathBuf> {
    std::env::var_os("AIFINA_LAN_HOME").map(PathBuf::from)
}

fn publish(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().ok_or("state directory missing")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    Ok(())
}

fn secret() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(hex::encode(bytes))
}

fn key(home: &Path, name: &str, create: bool) -> Result<ed25519_dalek::SigningKey> {
    Ok(aifina_api::pii_vault_runtime::load_or_init_external_signing_key(
        &home.join(name),
        create,
    )?)
}

pub(crate) fn initialize() -> Result<()> {
    let home = home().ok_or("set AIFINA_LAN_HOME to the private service directory")?;
    for name in ["authority", "assertion", "sessions"] {
        key(&home, name, true)?;
    }
    println!(
        "{}",
        STANDARD.encode(key(&home, "identity", true)?.verifying_key().as_bytes())
    );
    Ok(())
}

#[cfg(test)]
mod binding_tests;
