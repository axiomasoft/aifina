//! Locked, non-dumpable storage for the licensed local retrieval key.
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, aead::AeadInPlace};
use hkdf::Hkdf;
use memmap2::{Advice, MmapMut};
use sha2::Sha256;
use std::io;
use zeroize::Zeroize;

struct Locked(MmapMut);

impl Locked {
    fn new(len: usize) -> io::Result<Self> {
        let map = MmapMut::map_anon(len)?;
        map.advise(Advice::DontDump)?;
        map.lock()?;
        Ok(Self(map))
    }
}
impl Drop for Locked {
    fn drop(&mut self) {
        self.0[..].zeroize();
        let _ = self.0.unlock();
    }
}

/// Domain-separated DEK derived from verified local hardware shares.
pub struct RagDek(Locked);

impl RagDek {
    /// Lock the allocation before deriving any secret into it.
    pub fn derive(secret: &[u8; 32], pack_digest: &[u8; 32]) -> io::Result<Self> {
        let mut key = Locked::new(32)?;
        Hkdf::<Sha256>::new(Some(pack_digest), secret)
            .expand(b"aifina.local-ai.rag-dek.v1", &mut key.0)
            .map_err(|_| io::Error::other("RAG key derivation failed"))?;
        Ok(Self(key))
    }

    /// Authenticate and consume a shard in locked memory. The callback runs only after authentication.
    pub fn with_shard<R>(
        &self,
        nonce: &[u8; 24],
        aad: &[u8],
        sealed: &[u8],
        use_shard: impl FnOnce(&[u8]) -> R,
    ) -> io::Result<R> {
        let (ciphertext, tag) = sealed
            .split_last_chunk::<16>()
            .filter(|(body, _)| !body.is_empty())
            .ok_or(io::ErrorKind::InvalidData)?;
        let mut page = Locked::new(ciphertext.len())?;
        page.0.copy_from_slice(ciphertext);
        let cipher = XChaCha20Poly1305::new_from_slice(&self.0.0).map_err(io::Error::other)?;
        cipher
            .decrypt_in_place_detached(nonce.into(), aad, &mut page.0, tag.into())
            .map_err(|_| io::ErrorKind::InvalidData)?;
        Ok(use_shard(&page.0))
    }
}

#[test]
fn assistant_metering_locked_shard_authentication() -> io::Result<()> {
    if std::env::var_os("AIFINA_TEST_MLOCK_DENIED").is_some() {
        assert!(RagDek::derive(&[7; 32], &[2; 32]).is_err());
        return Ok(());
    }
    let child = std::process::Command::new("prlimit")
        .arg("--memlock=0:0")
        .arg(std::env::current_exe()?)
        .arg("assistant_metering_locked_shard_authentication")
        .env("AIFINA_TEST_MLOCK_DENIED", "1")
        .status()?;
    assert!(child.success());
    let key = RagDek::derive(&[7; 32], &[2; 32])?;
    let sealed = include_bytes!("../tests/fixtures/licensed_shard.xchacha20");
    assert!(key.with_shard(&[3; 24], &[2; 32], sealed, |b| b == [42; 4096])?);
    assert!(
        key.with_shard(&[3; 24], b"wrong", sealed, |_| unreachable!())
            .is_err()
    );
    Ok(())
}
