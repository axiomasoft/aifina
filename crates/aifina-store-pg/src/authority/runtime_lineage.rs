//! `RuntimeAuthorityTokenV1` (PureEdDSA Ed25519 + RFC 8785 JCS, `TTL <= 180 s`),
//! immutable `origin_lineage_id` UUIDv4 helpers, and `ExternalEffectIdempotencyKey`.

use std::collections::BTreeMap;

use aifina_core::canonicalize_jcs_bytes;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Canonical version tag for `RuntimeAuthorityTokenV1`.
pub const RUNTIME_AUTHORITY_VERSION: &str = "aifina.runtime_authority.v1";

/// Hard non-overridable TTL ceiling for `RuntimeAuthorityTokenV1` (`180_000 ms`).
pub const RUNTIME_AUTHORITY_MAX_TTL_MS: i64 = 180_000;

/// Canonical unsigned payload of [`RuntimeAuthorityTokenV1`] (all `i64` fields encoded as ASCII strings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeAuthorityTokenPayloadV1 {
    /// Must equal `"aifina.runtime_authority.v1"`.
    pub version: String,
    /// Signing key identifier (`kid`) resolved against the trusted key ring.
    pub kid: String,
    /// Organization ID (`org_...`).
    pub org_id: String,
    /// Active Data Plane pod ID.
    pub pod_id: String,
    /// Monotonic placement epoch (`i64` as decimal string).
    pub placement_epoch: String,
    /// Immutable database genesis UUIDv4 (never changes across DR promotions).
    pub origin_lineage_id: String,
    /// Active writer UUIDv4 (rotates on DR promotion).
    pub lineage_id: String,
    /// Authoritative expected writer epoch (`i64` as decimal string).
    pub expected_writer_epoch: String,
    /// Authoritative external effect high-water sequence (`i64` as decimal string).
    pub high_water_effect_seq: String,
    /// Issuance timestamp in Unix epoch ms (`i64` as decimal string).
    pub issued_at_utc_ms: String,
    /// Expiry timestamp in Unix epoch ms (`i64` as decimal string).
    pub expires_at_utc_ms: String,
}

/// Verified numeric and identity claims extracted from a valid [`RuntimeAuthorityTokenV1`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedAuthorityClaims {
    /// Verified signing key ID.
    pub kid: String,
    /// Organization ID.
    pub org_id: String,
    /// Pod ID.
    pub pod_id: String,
    /// Placement epoch (`>= 1`).
    pub placement_epoch: i64,
    /// Immutable origin lineage UUIDv4.
    pub origin_lineage_id: String,
    /// Active writer lineage UUIDv4.
    pub lineage_id: String,
    /// Expected writer epoch (`>= 1`).
    pub expected_writer_epoch: i64,
    /// External effect high-water sequence (`>= 0`).
    pub high_water_effect_seq: i64,
    /// Issuance timestamp (UTC ms).
    pub issued_at_utc_ms: i64,
    /// Expiry timestamp (UTC ms).
    pub expires_at_utc_ms: i64,
}

/// Ed25519-signed RFC 8785 JCS runtime authority token (`TTL <= 180 s`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeAuthorityTokenV1 {
    /// Canonical token payload.
    pub payload: RuntimeAuthorityTokenPayloadV1,
    /// Lowercase hex 64-byte PureEdDSA Ed25519 signature over RFC 8785 JCS of `payload`.
    pub signature_ed25519_hex: String,
}

impl RuntimeAuthorityTokenV1 {
    /// Signs `payload` over canonical RFC 8785 JCS using `key`, enforcing `0 < ttl <= 180_000 ms`.
    pub fn sign(payload: RuntimeAuthorityTokenPayloadV1, key: &SigningKey) -> Result<Self, String> {
        let _ = validate_payload_fields(&payload)?;
        let jcs = canonicalize_jcs_bytes(&payload).map_err(|e| format!("JCS failed: {e}"))?;
        let sig = key.sign(&jcs);
        Ok(Self {
            payload,
            signature_ed25519_hex: hex::encode(sig.to_bytes()),
        })
    }

    /// Verifies `kid` membership in `trusted_keys`, `issued <= now < expires`, `TTL <= 180 s`,
    /// and strict PureEdDSA Ed25519 signature over RFC 8785 JCS.
    pub fn verify(
        &self,
        trusted_keys: &BTreeMap<String, VerifyingKey>,
        now_utc_ms: i64,
    ) -> Result<VerifiedAuthorityClaims, String> {
        let claims = validate_payload_fields(&self.payload)?;
        if now_utc_ms < claims.issued_at_utc_ms || now_utc_ms >= claims.expires_at_utc_ms {
            return Err(format!(
                "authority token outside validity window [{}, {}): now={now_utc_ms}",
                claims.issued_at_utc_ms, claims.expires_at_utc_ms
            ));
        }
        let pubkey = trusted_keys
            .get(&self.payload.kid)
            .ok_or_else(|| format!("untrusted authority kid `{}`", self.payload.kid))?;
        let sig_bytes = hex::decode(&self.signature_ed25519_hex)
            .map_err(|_| "invalid hex in authority token signature".to_owned())?;
        let sig_arr: [u8; 64] = sig_bytes
            .try_into()
            .map_err(|_| "authority token Ed25519 signature must be 64 bytes".to_owned())?;
        let sig = Signature::from_bytes(&sig_arr);
        let jcs = canonicalize_jcs_bytes(&self.payload).map_err(|e| format!("JCS failed: {e}"))?;
        pubkey
            .verify_strict(&jcs, &sig)
            .map_err(|_| "authority token Ed25519 verification failed".to_owned())?;
        Ok(claims)
    }
}

fn validate_payload_fields(
    p: &RuntimeAuthorityTokenPayloadV1,
) -> Result<VerifiedAuthorityClaims, String> {
    if p.version != RUNTIME_AUTHORITY_VERSION {
        return Err(format!(
            "unsupported authority token version `{}`",
            p.version
        ));
    }
    if p.kid.trim().is_empty()
        || p.org_id.trim().is_empty()
        || p.pod_id.trim().is_empty()
        || p.origin_lineage_id.trim().is_empty()
        || p.lineage_id.trim().is_empty()
    {
        return Err("authority token contains empty required identifier".to_owned());
    }
    let placement_epoch: i64 = p
        .placement_epoch
        .parse()
        .map_err(|_| "bad placement_epoch".to_owned())?;
    let expected_writer_epoch: i64 = p
        .expected_writer_epoch
        .parse()
        .map_err(|_| "bad expected_writer_epoch".to_owned())?;
    let high_water_effect_seq: i64 = p
        .high_water_effect_seq
        .parse()
        .map_err(|_| "bad high_water_effect_seq".to_owned())?;
    let issued_at_utc_ms: i64 = p
        .issued_at_utc_ms
        .parse()
        .map_err(|_| "bad issued_at_utc_ms".to_owned())?;
    let expires_at_utc_ms: i64 = p
        .expires_at_utc_ms
        .parse()
        .map_err(|_| "bad expires_at_utc_ms".to_owned())?;

    if placement_epoch < 1 || expected_writer_epoch < 1 || high_water_effect_seq < 0 {
        return Err("authority token contains out-of-range epoch or sequence".to_owned());
    }
    let Some(ttl) = expires_at_utc_ms.checked_sub(issued_at_utc_ms) else {
        return Err("authority token TTL arithmetic overflow".to_owned());
    };
    if ttl <= 0 || ttl > RUNTIME_AUTHORITY_MAX_TTL_MS {
        return Err(format!(
            "authority token TTL {ttl} ms violates hard range (0, {RUNTIME_AUTHORITY_MAX_TTL_MS}]"
        ));
    }

    Ok(VerifiedAuthorityClaims {
        kid: p.kid.clone(),
        org_id: p.org_id.clone(),
        pod_id: p.pod_id.clone(),
        placement_epoch,
        origin_lineage_id: p.origin_lineage_id.clone(),
        lineage_id: p.lineage_id.clone(),
        expected_writer_epoch,
        high_water_effect_seq,
        issued_at_utc_ms,
        expires_at_utc_ms,
    })
}

/// Deterministic external gateway idempotency key derived strictly from immutable
/// `origin_lineage_id` (`sha256(format!("{origin_lineage_id}:{org_id}:{cmd_id}"))`).
#[must_use]
pub fn external_effect_idempotency_key(
    origin_lineage_id: &str,
    org_id: &str,
    cmd_id: &str,
) -> String {
    let preimage = format!("{origin_lineage_id}:{org_id}:{cmd_id}");
    hex::encode(Sha256::digest(preimage.as_bytes()))
}

/// Generates a CSPRNG RFC 4122 UUIDv4 string for database lineage identifiers.
pub fn generate_lineage_uuid_v4() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| format!("CSPRNG failed for lineage UUIDv4: {e}"))?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    ))
}
