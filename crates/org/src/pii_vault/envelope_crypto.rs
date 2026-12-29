//! Thin facade over [`erp_sdk_org::pii_vault::envelope_crypto`] using `aifina.pii.*` domains.

use erp_sdk_org::pii_vault::{PiiVaultError, PiiVaultProfile};
use erp_sdk_ports::{ExternalRetentionKeyringPort, SubjectKeySlotRef};
use zeroize::Zeroizing;

pub use erp_sdk_org::pii_vault::envelope_crypto::{AadContextParts, DEK_LEN, SubjectDekPair, XCHACHA_NONCE_LEN};

use crate::pii_vault::ru_profile::Ru152FzProfile;

/// In-memory external retention keyring seeded with `aifina.pii.external_slot_kek.v1`.
#[derive(Debug)]
pub struct InMemoryExternalRetentionKeyring(
    erp_sdk_org::pii_vault::InMemoryExternalRetentionKeyring,
);

impl Default for InMemoryExternalRetentionKeyring {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryExternalRetentionKeyring {
    /// Creates an empty in-memory retention keyring using AiFina's HKDF `info` label.
    #[must_use]
    pub fn new() -> Self {
        Self(
            erp_sdk_org::pii_vault::InMemoryExternalRetentionKeyring::with_slot_kek_info(
                Ru152FzProfile::crypto_domain().external_slot_kek_info,
            ),
        )
    }
}

impl ExternalRetentionKeyringPort for InMemoryExternalRetentionKeyring {
    fn get_or_create_bucket_key(
        &self,
        bucket_id: &str,
    ) -> Result<Zeroizing<[u8; DEK_LEN]>, erp_sdk_ports::RetentionKeyringError> {
        self.0.get_or_create_bucket_key(bucket_id)
    }

    fn get_bucket_key(
        &self,
        bucket_id: &str,
    ) -> Result<Zeroizing<[u8; DEK_LEN]>, erp_sdk_ports::RetentionKeyringError> {
        self.0.get_bucket_key(bucket_id)
    }

    fn shred_bucket(&self, bucket_id: &str) -> Result<(), erp_sdk_ports::RetentionKeyringError> {
        self.0.shred_bucket(bucket_id)
    }

    fn get_or_create_subject_slot_key(
        &self,
        slot: &SubjectKeySlotRef,
    ) -> Result<Zeroizing<[u8; DEK_LEN]>, erp_sdk_ports::RetentionKeyringError> {
        self.0.get_or_create_subject_slot_key(slot)
    }

    fn get_subject_slot_key(
        &self,
        slot: &SubjectKeySlotRef,
    ) -> Result<Zeroizing<[u8; DEK_LEN]>, erp_sdk_ports::RetentionKeyringError> {
        self.0.get_subject_slot_key(slot)
    }

    fn revoke_subject_slot(
        &self,
        slot: &SubjectKeySlotRef,
    ) -> Result<(), erp_sdk_ports::RetentionKeyringError> {
        self.0.revoke_subject_slot(slot)
    }

    fn is_subject_slot_revoked(
        &self,
        slot: &SubjectKeySlotRef,
    ) -> Result<bool, erp_sdk_ports::RetentionKeyringError> {
        self.0.is_subject_slot_revoked(slot)
    }
}

/// Envelope cryptography facade binding `aifina.pii.*` domain-separation prefixes.
pub struct PiiEnvelopeCrypto;

impl PiiEnvelopeCrypto {
    /// Generates two independent 256-bit DEKs via OS CSPRNG.
    pub fn generate_subject_deks() -> Result<SubjectDekPair, PiiVaultError> {
        erp_sdk_org::pii_vault::PiiEnvelopeCrypto::generate_subject_deks()
    }

    /// Generates a fresh nonzero 32-byte key via OS CSPRNG.
    pub fn generate_nonzero_key_32() -> Result<Zeroizing<[u8; DEK_LEN]>, PiiVaultError> {
        erp_sdk_org::pii_vault::PiiEnvelopeCrypto::generate_nonzero_key_32()
    }

    /// Generates a fresh nonzero 24-byte nonce via OS CSPRNG.
    pub fn generate_nonce_24() -> Result<[u8; XCHACHA_NONCE_LEN], PiiVaultError> {
        erp_sdk_org::pii_vault::PiiEnvelopeCrypto::generate_nonce_24()
    }

    /// Computes lowercase SHA-256 hex digest of a 32-byte DEK.
    #[must_use]
    pub fn dek_sha256_hex(dek: &[u8; DEK_LEN]) -> String {
        erp_sdk_org::pii_vault::PiiEnvelopeCrypto::dek_sha256_hex(dek)
    }

    /// Combines multiple destroyed DEK digests into one deterministic SHA-256 hex fingerprint.
    #[must_use]
    pub fn combine_destroyed_key_digests(digests: &[&str]) -> String {
        erp_sdk_org::pii_vault::PiiEnvelopeCrypto::combine_destroyed_key_digests(digests)
    }

    /// Reconstructs canonical AAD from trusted row identity.
    #[must_use]
    pub fn build_aad(parts: &AadContextParts<'_>) -> String {
        erp_sdk_org::pii_vault::PiiEnvelopeCrypto::build_aad(parts)
    }

    /// Encrypts plaintext PII bytes under `dek` using `XChaCha20-Poly1305`.
    pub fn encrypt_payload(
        dek: &[u8; DEK_LEN],
        aad_parts: &AadContextParts<'_>,
        plaintext: &[u8],
    ) -> Result<([u8; XCHACHA_NONCE_LEN], String, Vec<u8>), PiiVaultError> {
        erp_sdk_org::pii_vault::PiiEnvelopeCrypto::encrypt_payload(dek, aad_parts, plaintext)
    }

    /// Decrypts ciphertext bytes under `dek` using `XChaCha20-Poly1305`.
    pub fn decrypt_payload(
        dek: &[u8; DEK_LEN],
        aad_parts: &AadContextParts<'_>,
        nonce_24b: &[u8],
        ciphertext: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, PiiVaultError> {
        erp_sdk_org::pii_vault::PiiEnvelopeCrypto::decrypt_payload(
            dek,
            aad_parts,
            nonce_24b,
            ciphertext,
        )
    }

    /// Wraps a DEK using the external retention keyring and `aifina.pii.wrap.v1` AAD prefix.
    pub fn wrap_dek_external(
        keyring: &dyn ExternalRetentionKeyringPort,
        slot: &SubjectKeySlotRef,
        dek: &[u8; DEK_LEN],
    ) -> Result<Vec<u8>, PiiVaultError> {
        erp_sdk_org::pii_vault::PiiEnvelopeCrypto::wrap_dek_external_with_prefix(
            keyring,
            slot,
            dek,
            &Ru152FzProfile::crypto_domain().wrap_aad_prefix,
        )
    }

    /// Unwraps a DEK using the external retention keyring and `aifina.pii.wrap.v1` AAD prefix.
    pub fn unwrap_dek_external(
        keyring: &dyn ExternalRetentionKeyringPort,
        slot: &SubjectKeySlotRef,
        wrapped_blob: &[u8],
    ) -> Result<Zeroizing<[u8; DEK_LEN]>, PiiVaultError> {
        erp_sdk_org::pii_vault::PiiEnvelopeCrypto::unwrap_dek_external_with_prefix(
            keyring,
            slot,
            wrapped_blob,
            &Ru152FzProfile::crypto_domain().wrap_aad_prefix,
        )
    }

    /// Performs O(1) KEK rotation rewrap with `aifina.pii.wrap.v1`.
    pub fn rewrap_dek_for_kek_rotation(
        keyring: &dyn ExternalRetentionKeyringPort,
        old_slot: &SubjectKeySlotRef,
        new_slot: &SubjectKeySlotRef,
        wrapped_blob: &[u8],
    ) -> Result<Vec<u8>, PiiVaultError> {
        erp_sdk_org::pii_vault::PiiEnvelopeCrypto::rewrap_dek_for_kek_rotation_with_prefix(
            keyring,
            old_slot,
            new_slot,
            wrapped_blob,
            &Ru152FzProfile::crypto_domain().wrap_aad_prefix,
        )
    }

    /// Derives an organization-specific versioned 256-bit Blind Index Key (`BIK_org`).
    pub fn derive_bik_org(
        org_id: &str,
        org_kek: &[u8; DEK_LEN],
        bik_version: u32,
        bik_salt: &[u8],
    ) -> Result<Zeroizing<[u8; DEK_LEN]>, PiiVaultError> {
        erp_sdk_org::pii_vault::PiiEnvelopeCrypto::derive_index_key_org_with_prefix(
            org_id,
            org_kek,
            bik_version,
            bik_salt,
            &Ru152FzProfile::crypto_domain().index_key_info_prefix,
        )
    }
}
