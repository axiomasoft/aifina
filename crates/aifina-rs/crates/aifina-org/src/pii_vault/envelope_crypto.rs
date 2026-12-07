//! Per-subject `XChaCha20-Poly1305` envelope cryptography, trusted AAD reconstruction,
//! O(1) KEK rotation rewrapping, `ExternalRetentionKeyringPort` custody, and versioned
//! `HKDF-SHA256` organization blind-index key (`BIK_org`) derivation (`ADR-013 §2`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use aifina_ports::{ExternalRetentionKeyringPort, RetentionKeyringError, SubjectKeySlotRef};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::pii_vault::PiiVaultError;

/// Exact 24-byte nonce length for `XChaCha20-Poly1305`.
pub const XCHACHA_NONCE_LEN: usize = 24;
/// Exact 32-byte key length for 256-bit `XChaCha20-Poly1305` DEKs and BIKs.
pub const DEK_LEN: usize = 32;

/// Trusted row-identity components bound into AEAD AAD (`{org_id}:{subject_id}:{key_id}:{schema_version}`).
///
/// Intentionally excludes `kek_version` so KEK rotation rewraps `wrapped_dek_blob` in O(1)
/// without re-encrypting `pii_vault_cipher.ciphertext_blob` (`OPUS-Z7-13`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AadContextParts<'a> {
    /// Trusted tenant organization ID (`org_...`).
    pub org_id: &'a str,
    /// Trusted subject ID (`pii_...`).
    pub subject_id: &'a str,
    /// Trusted `pii_vault_key.id`.
    pub key_id: &'a str,
    /// Payload schema version (`>= 1`).
    pub schema_version: u32,
}

impl AadContextParts<'_> {
    /// Reconstructs the canonical AAD string from trusted row identity.
    #[must_use]
    pub fn to_aad_string(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.org_id, self.subject_id, self.key_id, self.schema_version
        )
    }
}

/// Pair of two independent 256-bit CSPRNG DEKs generated for a new PII subject.
/// Automatically zeroized on [`Drop`].
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct SubjectDekPair {
    /// Statutory core slot DEK (`CORE_STATUTORY_DEK`).
    pub core_statutory_dek: [u8; DEK_LEN],
    /// Operational slot DEK (`OPT_OPERATIONAL_DEK`).
    pub opt_operational_dek: [u8; DEK_LEN],
}

impl SubjectDekPair {
    /// Returns a zeroizing copy of the `CORE_STATUTORY_DEK`.
    #[must_use]
    pub fn core_zeroizing(&self) -> Zeroizing<[u8; DEK_LEN]> {
        Zeroizing::new(self.core_statutory_dek)
    }

    /// Returns a zeroizing copy of the `OPT_OPERATIONAL_DEK`.
    #[must_use]
    pub fn opt_zeroizing(&self) -> Zeroizing<[u8; DEK_LEN]> {
        Zeroizing::new(self.opt_operational_dek)
    }
}

/// Stateless RustCrypto envelope encryption facade (`XChaCha20-Poly1305` + `HKDF-SHA256` + `Zeroizing`).
pub struct PiiEnvelopeCrypto;

impl PiiEnvelopeCrypto {
    /// Generates two independent, nonzero 256-bit DEKs via OS CSPRNG (`getrandom`).
    pub fn generate_subject_deks() -> Result<SubjectDekPair, PiiVaultError> {
        let core = Self::generate_nonzero_key_32()?;
        let opt = Self::generate_nonzero_key_32()?;
        if core.as_slice() == opt.as_slice() {
            return Err(PiiVaultError::Crypto(
                "CSPRNG produced identical CORE and OPT DEKs".to_owned(),
            ));
        }
        Ok(SubjectDekPair {
            core_statutory_dek: *core,
            opt_operational_dek: *opt,
        })
    }

    /// Generates a fresh, guaranteed nonzero 32-byte key via OS CSPRNG.
    pub fn generate_nonzero_key_32() -> Result<Zeroizing<[u8; DEK_LEN]>, PiiVaultError> {
        let mut buf = Zeroizing::new([0u8; DEK_LEN]);
        getrandom::fill(buf.as_mut())
            .map_err(|e| PiiVaultError::Crypto(format!("CSPRNG key failure: {e}")))?;
        if buf.iter().all(|&b| b == 0) {
            return Err(PiiVaultError::Crypto(
                "CSPRNG returned all-zero 32-byte key".to_owned(),
            ));
        }
        Ok(buf)
    }

    /// Generates a fresh, guaranteed nonzero 24-byte XChaCha20 nonce via OS CSPRNG.
    pub fn generate_nonce_24() -> Result<[u8; XCHACHA_NONCE_LEN], PiiVaultError> {
        let mut nonce = [0u8; XCHACHA_NONCE_LEN];
        getrandom::fill(&mut nonce)
            .map_err(|e| PiiVaultError::Crypto(format!("CSPRNG nonce failure: {e}")))?;
        if nonce.iter().all(|&b| b == 0) {
            return Err(PiiVaultError::Crypto(
                "CSPRNG returned all-zero 24-byte nonce".to_owned(),
            ));
        }
        Ok(nonce)
    }

    /// Computes lowercase SHA-256 hex digest of a 32-byte DEK (stored as `dek_sha256_hex`).
    #[must_use]
    pub fn dek_sha256_hex(dek: &[u8; DEK_LEN]) -> String {
        hex::encode(Sha256::digest(dek))
    }

    /// Computes combined deterministic SHA-256 hex fingerprint over multiple destroyed DEK digests.
    #[must_use]
    pub fn combine_destroyed_key_digests(digests: &[&str]) -> String {
        let mut sorted: Vec<&str> = digests.to_vec();
        sorted.sort_unstable();
        let mut h = Sha256::new();
        for d in sorted {
            h.update(d.as_bytes());
            h.update(b"\n");
        }
        hex::encode(h.finalize())
    }

    /// Reconstructs canonical AAD from trusted row identity (`{org_id}:{subject_id}:{key_id}:{schema_version}`).
    #[must_use]
    pub fn build_aad(parts: &AadContextParts<'_>) -> String {
        parts.to_aad_string()
    }

    /// Encrypts plaintext PII bytes under `dek` using `XChaCha20-Poly1305` with a fresh 24-byte nonce
    /// and AAD reconstructed from trusted row identity.
    pub fn encrypt_payload(
        dek: &[u8; DEK_LEN],
        aad_parts: &AadContextParts<'_>,
        plaintext: &[u8],
    ) -> Result<([u8; XCHACHA_NONCE_LEN], String, Vec<u8>), PiiVaultError> {
        if aad_parts.schema_version == 0 {
            return Err(PiiVaultError::Crypto(
                "schema_version must be >= 1".to_owned(),
            ));
        }
        let nonce = Self::generate_nonce_24()?;
        let aad = aad_parts.to_aad_string();
        let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(dek));
        let ct = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| PiiVaultError::Crypto("XChaCha20-Poly1305 encrypt failed".to_owned()))?;
        Ok((nonce, aad, ct))
    }

    /// Decrypts ciphertext PII bytes under `dek`, reconstructing AAD from trusted row identity.
    /// Rejects all-zero nonces, mismatched length, or any tampered `(org_id, subject_id, key_id, schema_version)`.
    pub fn decrypt_payload(
        dek: &[u8; DEK_LEN],
        aad_parts: &AadContextParts<'_>,
        nonce_24: &[u8],
        ciphertext: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, PiiVaultError> {
        if nonce_24.len() != XCHACHA_NONCE_LEN || nonce_24.iter().all(|&b| b == 0) {
            return Err(PiiVaultError::Crypto(
                "invalid or all-zero 24-byte XChaCha20 nonce".to_owned(),
            ));
        }
        let aad = aad_parts.to_aad_string();
        let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(dek));
        let pt = cipher
            .decrypt(
                XNonce::from_slice(nonce_24),
                Payload {
                    msg: ciphertext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| {
                PiiVaultError::Crypto(
                    "XChaCha20-Poly1305 Poly1305 authentication failed".to_owned(),
                )
            })?;
        Ok(Zeroizing::new(pt))
    }

    /// Wraps a 32-byte subject DEK under the external per-subject-slot custody key (`KEK_org_ret_<YYYYQn>`).
    /// Output layout: `nonce_24b (24 B) || aead_ciphertext (32 + 16 B)`.
    pub fn wrap_dek_external(
        keyring: &dyn ExternalRetentionKeyringPort,
        slot: &SubjectKeySlotRef,
        dek: &[u8; DEK_LEN],
    ) -> Result<Vec<u8>, PiiVaultError> {
        let wrapping_key = keyring.get_or_create_subject_slot_key(slot)?;
        let nonce = Self::generate_nonce_24()?;
        let aad = format!("aifina.pii.wrap.v1:{}", slot.canonical_id());
        let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(&wrapping_key[..]));
        let ct = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: dek,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| PiiVaultError::Crypto("DEK wrap failed".to_owned()))?;
        let mut wrapped = Vec::with_capacity(XCHACHA_NONCE_LEN + ct.len());
        wrapped.extend_from_slice(&nonce);
        wrapped.extend_from_slice(&ct);
        Ok(wrapped)
    }

    /// Unwraps a 32-byte subject DEK using the external keyring. Fails if the slot was revoked,
    /// the quarterly bucket was shredded, or the slot identity does not match.
    pub fn unwrap_dek_external(
        keyring: &dyn ExternalRetentionKeyringPort,
        slot: &SubjectKeySlotRef,
        wrapped_blob: &[u8],
    ) -> Result<Zeroizing<[u8; DEK_LEN]>, PiiVaultError> {
        if wrapped_blob.len() != XCHACHA_NONCE_LEN + DEK_LEN + 16 {
            return Err(PiiVaultError::Crypto(
                "invalid wrapped DEK length".to_owned(),
            ));
        }
        let nonce = &wrapped_blob[..XCHACHA_NONCE_LEN];
        if nonce.iter().all(|&b| b == 0) {
            return Err(PiiVaultError::Crypto("all-zero DEK wrap nonce".to_owned()));
        }
        let wrapping_key = keyring.get_subject_slot_key(slot)?;
        let aad = format!("aifina.pii.wrap.v1:{}", slot.canonical_id());
        let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(&wrapping_key[..]));
        let plain = Zeroizing::new(
            cipher
                .decrypt(
                    XNonce::from_slice(nonce),
                    Payload {
                        msg: &wrapped_blob[XCHACHA_NONCE_LEN..],
                        aad: aad.as_bytes(),
                    },
                )
                .map_err(|_| {
                    PiiVaultError::Crypto("DEK unwrap authentication failed".to_owned())
                })?,
        );
        if plain.len() != DEK_LEN {
            return Err(PiiVaultError::Crypto(
                "unwrapped DEK length mismatch".to_owned(),
            ));
        }
        let mut dek = Zeroizing::new([0u8; DEK_LEN]);
        dek.copy_from_slice(&plain);
        Ok(dek)
    }

    /// Performs O(1) KEK rotation by unwrapping `wrapped_blob` from `old_slot` and rewrapping
    /// under `new_slot` (new `kek_version` / bucket) while leaving all `pii_vault_cipher` payload
    /// bytes and nonces untouched!
    pub fn rewrap_dek_for_kek_rotation(
        keyring: &dyn ExternalRetentionKeyringPort,
        old_slot: &SubjectKeySlotRef,
        new_slot: &SubjectKeySlotRef,
        wrapped_blob: &[u8],
    ) -> Result<Vec<u8>, PiiVaultError> {
        let dek = Self::unwrap_dek_external(keyring, old_slot, wrapped_blob)?;
        Self::wrap_dek_external(keyring, new_slot, &dek)
    }

    /// Derives an organization-specific, versioned 256-bit Blind Index Key (`BIK_org`) via
    /// `HKDF-SHA256(ikm = org_kek, salt = bik_salt, info = "aifina.pii.bik.v1:{org_id}:v{bik_version}")`.
    pub fn derive_bik_org(
        org_id: &str,
        org_kek: &[u8; DEK_LEN],
        bik_version: u32,
        bik_salt: &[u8],
    ) -> Result<Zeroizing<[u8; DEK_LEN]>, PiiVaultError> {
        if bik_version == 0 || bik_salt.len() < 16 {
            return Err(PiiVaultError::Crypto(
                "BIK derivation requires bik_version >= 1 and >= 16-byte salt".to_owned(),
            ));
        }
        let hk = Hkdf::<Sha256>::new(Some(bik_salt), org_kek);
        let info = format!("aifina.pii.bik.v1:{org_id}:v{bik_version}");
        let mut bik = Zeroizing::new([0u8; DEK_LEN]);
        hk.expand(info.as_bytes(), bik.as_mut())
            .map_err(|_| PiiVaultError::Crypto("HKDF-SHA256 BIK expansion failed".to_owned()))?;
        Ok(bik)
    }
}

/// Thread-safe in-memory [`ExternalRetentionKeyringPort`] for deterministic unit & cloud-KMS
/// simulation tests (enforces exact same per-subject-slot custody & permanent revocation rules).
#[derive(Debug, Default)]
pub struct InMemoryExternalRetentionKeyring {
    state: Mutex<InMemoryKeyringState>,
}

#[derive(Debug, Default)]
struct InMemoryKeyringState {
    buckets: BTreeMap<String, Zeroizing<[u8; 32]>>,
    subject_slots: BTreeMap<String, Zeroizing<[u8; 32]>>,
    revoked_slots: BTreeSet<String>,
}

fn slot_key_matches_subject_slot(canonical_key: &str, slot: &SubjectKeySlotRef) -> bool {
    let mut parts = canonical_key.splitn(4, ':');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(org), Some(_bucket), Some(subject), Some(key_slot)) => {
            org == slot.org_id && subject == slot.subject_id && key_slot == slot.key_slot
        }
        _ => false,
    }
}

impl InMemoryExternalRetentionKeyring {
    /// Creates an empty in-memory external retention keyring.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

fn derive_mem_slot_kek(
    bucket: &[u8; 32],
    slot_secret: &[u8; 32],
    slot: &SubjectKeySlotRef,
) -> Result<Zeroizing<[u8; 32]>, RetentionKeyringError> {
    let mut ikm = Zeroizing::new([0u8; 64]);
    ikm[..32].copy_from_slice(bucket);
    ikm[32..].copy_from_slice(slot_secret);
    let canonical = slot.canonical_id();
    let hk = Hkdf::<Sha256>::new(Some(canonical.as_bytes()), &ikm[..]);
    let mut okm = Zeroizing::new([0u8; 32]);
    hk.expand(b"aifina.pii.external_slot_kek.v1", okm.as_mut())
        .map_err(|_| RetentionKeyringError::CorruptedPayload)?;
    Ok(okm)
}

impl ExternalRetentionKeyringPort for InMemoryExternalRetentionKeyring {
    fn get_or_create_bucket_key(
        &self,
        bucket_id: &str,
    ) -> Result<Zeroizing<[u8; 32]>, RetentionKeyringError> {
        let mut g = self
            .state
            .lock()
            .map_err(|_| RetentionKeyringError::Io("keyring lock poisoned".to_owned()))?;
        if let Some(k) = g.buckets.get(bucket_id) {
            return Ok(Zeroizing::new(**k));
        }
        let mut k = Zeroizing::new([0u8; 32]);
        getrandom::fill(k.as_mut())
            .map_err(|e| RetentionKeyringError::RngFailure(e.to_string()))?;
        g.buckets.insert(bucket_id.to_owned(), Zeroizing::new(*k));
        Ok(k)
    }

    fn get_bucket_key(
        &self,
        bucket_id: &str,
    ) -> Result<Zeroizing<[u8; 32]>, RetentionKeyringError> {
        let g = self
            .state
            .lock()
            .map_err(|_| RetentionKeyringError::Io("keyring lock poisoned".to_owned()))?;
        g.buckets
            .get(bucket_id)
            .map(|k| Zeroizing::new(**k))
            .ok_or_else(|| RetentionKeyringError::BucketShredded(bucket_id.to_owned()))
    }

    fn shred_bucket(&self, bucket_id: &str) -> Result<(), RetentionKeyringError> {
        let mut g = self
            .state
            .lock()
            .map_err(|_| RetentionKeyringError::Io("keyring lock poisoned".to_owned()))?;
        let _ = g.buckets.remove(bucket_id);
        Ok(())
    }

    fn get_or_create_subject_slot_key(
        &self,
        slot: &SubjectKeySlotRef,
    ) -> Result<Zeroizing<[u8; 32]>, RetentionKeyringError> {
        let mut g = self
            .state
            .lock()
            .map_err(|_| RetentionKeyringError::Io("keyring lock poisoned".to_owned()))?;
        let canonical = slot.canonical_id();
        let identity = slot.subject_slot_identity();
        if g.revoked_slots.contains(&canonical) || g.revoked_slots.contains(&identity) {
            return Err(RetentionKeyringError::SubjectSlotRevoked(canonical));
        }
        let bname = slot.org_bucket_key();
        let bucket = if let Some(b) = g.buckets.get(&bname) {
            Zeroizing::new(**b)
        } else {
            let mut b = Zeroizing::new([0u8; 32]);
            getrandom::fill(b.as_mut())
                .map_err(|e| RetentionKeyringError::RngFailure(e.to_string()))?;
            g.buckets.insert(bname, Zeroizing::new(*b));
            b
        };
        let slot_secret = if let Some(s) = g.subject_slots.get(&canonical) {
            Zeroizing::new(**s)
        } else {
            let mut s = Zeroizing::new([0u8; 32]);
            getrandom::fill(s.as_mut())
                .map_err(|e| RetentionKeyringError::RngFailure(e.to_string()))?;
            g.subject_slots.insert(canonical, Zeroizing::new(*s));
            s
        };
        derive_mem_slot_kek(&bucket, &slot_secret, slot)
    }

    fn get_subject_slot_key(
        &self,
        slot: &SubjectKeySlotRef,
    ) -> Result<Zeroizing<[u8; 32]>, RetentionKeyringError> {
        let g = self
            .state
            .lock()
            .map_err(|_| RetentionKeyringError::Io("keyring lock poisoned".to_owned()))?;
        let canonical = slot.canonical_id();
        let identity = slot.subject_slot_identity();
        if g.revoked_slots.contains(&canonical) || g.revoked_slots.contains(&identity) {
            return Err(RetentionKeyringError::SubjectSlotRevoked(canonical));
        }
        let bname = slot.org_bucket_key();
        let bucket = g
            .buckets
            .get(&bname)
            .ok_or(RetentionKeyringError::BucketShredded(bname))?;
        let slot_secret = g
            .subject_slots
            .get(&canonical)
            .ok_or(RetentionKeyringError::SubjectSlotMissing(canonical))?;
        derive_mem_slot_kek(bucket, slot_secret, slot)
    }

    fn revoke_subject_slot(&self, slot: &SubjectKeySlotRef) -> Result<(), RetentionKeyringError> {
        let mut g = self
            .state
            .lock()
            .map_err(|_| RetentionKeyringError::Io("keyring lock poisoned".to_owned()))?;
        let canonical = slot.canonical_id();
        let identity = slot.subject_slot_identity();
        // Blocker 5 invariant: remove & zeroize EVERY historical/pre-rotation bucket secret for
        // `(org_id, subject_id, key_slot)` without disturbing any other subject in those buckets!
        let matching_keys: Vec<String> = g
            .subject_slots
            .keys()
            .filter(|k| slot_key_matches_subject_slot(k, slot))
            .cloned()
            .collect();
        for k in matching_keys {
            let _ = g.subject_slots.remove(&k);
        }
        g.revoked_slots.insert(canonical);
        g.revoked_slots.insert(identity);
        Ok(())
    }

    fn is_subject_slot_revoked(
        &self,
        slot: &SubjectKeySlotRef,
    ) -> Result<bool, RetentionKeyringError> {
        let g = self
            .state
            .lock()
            .map_err(|_| RetentionKeyringError::Io("keyring lock poisoned".to_owned()))?;
        Ok(g.revoked_slots.contains(&slot.canonical_id())
            || g.revoked_slots.contains(&slot.subject_slot_identity()))
    }
}
