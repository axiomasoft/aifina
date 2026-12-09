//! PureEdDSA Ed25519 Partner Context Switching Assertion over RFC 8785 JCS (`assertion.rs`).
//!
//! Enforces:
//! - Hard un-overridable `MAX_ASSERTION_TTL_SECS = 45` seconds ceiling.
//! - Canonical RFC 8785 JCS payload serialization on all external seams.
//! - Dedicated `key_id` lookup in `PartnerAssertionVerifier` (unknown `key_id` fails closed).

use std::collections::BTreeMap;

use aifina_core::canonicalize_jcs_bytes;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::PartnerError;
use crate::conveyor::ConveyorRole;

/// Hard un-overridable ceiling on partner context-switch assertion lifetime (`45 s`).
pub const MAX_ASSERTION_TTL_SECS: i64 = 45;

/// Canonical partner context-switching assertion payload signed with PureEdDSA Ed25519.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartnerContextAssertion {
    /// Partner accounting firm ID (`prt_...` / `org_...`).
    pub partner_firm_id: String,
    /// Partner staff record ID (`pst_...`).
    pub staff_id: String,
    /// Staff identity ID (`usr_...`).
    pub staff_identity_id: String,
    /// Authoritative `cp_partner_firm.staff_epoch`.
    pub staff_epoch: i64,
    /// Authoritative `cp_partner_staff.assignment_epoch`.
    pub assignment_epoch: i64,
    /// Authoritative `cp_partner_client_grant.engagement_epoch`.
    pub engagement_epoch: i64,
    /// Target client organization ID (`org_...`).
    pub target_org_id: String,
    /// Active conveyor lane role for this client context.
    pub lane_role: ConveyorRole,
    /// Optional MChD 003 registry GUID bound to the client grant.
    pub mchd_guid: Option<String>,
    /// Unix epoch seconds when assertion was issued.
    pub issued_at: i64,
    /// Unix epoch seconds when assertion expires (`expires_at - issued_at <= 45`).
    pub expires_at: i64,
}

impl PartnerContextAssertion {
    /// Validates structural bounds and hard `TTL <= 45s` ceiling.
    pub fn validate_bounds(&self, now_secs: i64) -> Result<(), PartnerError> {
        if self.partner_firm_id.trim().is_empty()
            || self.staff_id.trim().is_empty()
            || self.staff_identity_id.trim().is_empty()
            || self.target_org_id.trim().is_empty()
        {
            return Err(PartnerError::InvalidAssertion(
                "partner assertion missing required identifier".to_owned(),
            ));
        }
        if self.staff_epoch < 1 || self.assignment_epoch < 1 || self.engagement_epoch < 1 {
            return Err(PartnerError::InvalidAssertion(
                "partner assertion epochs must be >= 1".to_owned(),
            ));
        }
        let ttl = self.expires_at.saturating_sub(self.issued_at);
        if ttl <= 0 || ttl > MAX_ASSERTION_TTL_SECS {
            return Err(PartnerError::InvalidAssertion(format!(
                "partner assertion TTL {ttl}s violates hard 1..={MAX_ASSERTION_TTL_SECS}s bound"
            )));
        }
        if now_secs < self.issued_at.saturating_sub(5) {
            return Err(PartnerError::InvalidAssertion(
                "partner assertion issued_at is in the future".to_owned(),
            ));
        }
        if now_secs >= self.expires_at {
            return Err(PartnerError::InvalidAssertion(
                "partner assertion has expired".to_owned(),
            ));
        }
        Ok(())
    }

    /// Canonical RFC 8785 JCS bytes of the assertion payload.
    pub fn to_jcs_bytes(&self) -> Result<Vec<u8>, PartnerError> {
        canonicalize_jcs_bytes(self).map_err(|e| PartnerError::InvalidAssertion(e.to_string()))
    }
}

/// Signed PureEdDSA Ed25519 envelope carrying `key_id` and JCS-signed [`PartnerContextAssertion`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignedPartnerAssertion {
    /// Key identifier in the partner assertion key ring.
    pub key_id: String,
    /// Assertion payload.
    pub payload: PartnerContextAssertion,
    /// 64-byte PureEdDSA Ed25519 signature over `canonicalize_jcs_bytes(&payload)` in lowercase hex.
    pub signature_hex: String,
}

/// Dedicated Ed25519 signer for partner context assertions (sourced from secret store).
#[derive(Clone)]
pub struct PartnerAssertionSigner {
    key_id: String,
    signing_key: SigningKey,
}

impl PartnerAssertionSigner {
    /// Creates a new signer with explicit `key_id` and Ed25519 `SigningKey`.
    pub fn new(key_id: impl Into<String>, signing_key: SigningKey) -> Result<Self, PartnerError> {
        let key_id = key_id.into();
        if key_id.trim().is_empty() {
            return Err(PartnerError::InvalidAssertion(
                "partner assertion signer key_id must not be empty".to_owned(),
            ));
        }
        Ok(Self {
            key_id,
            signing_key,
        })
    }

    /// Returns the signer's `key_id`.
    #[must_use]
    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    /// Returns the corresponding Ed25519 [`VerifyingKey`].
    #[must_use]
    pub fn verifying_key(&self) -> VerifyingKey {
        self.signing_key.verifying_key()
    }

    /// Signs a [`PartnerContextAssertion`] after clamping/validating `TTL <= 45s`.
    pub fn sign(
        &self,
        payload: PartnerContextAssertion,
    ) -> Result<SignedPartnerAssertion, PartnerError> {
        let ttl = payload.expires_at.saturating_sub(payload.issued_at);
        if ttl <= 0 || ttl > MAX_ASSERTION_TTL_SECS {
            return Err(PartnerError::InvalidAssertion(format!(
                "cannot sign assertion with TTL {ttl}s > {MAX_ASSERTION_TTL_SECS}s"
            )));
        }
        let jcs_bytes = payload.to_jcs_bytes()?;
        let sig = self.signing_key.sign(&jcs_bytes);
        Ok(SignedPartnerAssertion {
            key_id: self.key_id.clone(),
            payload,
            signature_hex: hex::encode(sig.to_bytes()),
        })
    }
}

/// Verifier ring for [`SignedPartnerAssertion`] — unknown `key_id` fails closed.
#[derive(Debug, Clone, Default)]
pub struct PartnerAssertionVerifier {
    keys: BTreeMap<String, VerifyingKey>,
}

impl PartnerAssertionVerifier {
    /// Creates an empty verifier ring (fails closed for all assertions until keys are registered).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a trusted `(key_id, VerifyingKey)` pair.
    pub fn register_key(&mut self, key_id: impl Into<String>, vk: VerifyingKey) {
        self.keys.insert(key_id.into(), vk);
    }

    /// Verifies `key_id`, PureEdDSA Ed25519 signature over JCS, and `TTL <= 45s` / expiry.
    pub fn verify<'a>(
        &self,
        signed: &'a SignedPartnerAssertion,
        now_secs: i64,
    ) -> Result<&'a PartnerContextAssertion, PartnerError> {
        let Some(vk) = self.keys.get(&signed.key_id) else {
            return Err(PartnerError::InvalidAssertion(format!(
                "unknown partner assertion key_id `{}`",
                signed.key_id
            )));
        };
        let sig_bytes = hex::decode(&signed.signature_hex).map_err(|e| {
            PartnerError::InvalidAssertion(format!("invalid signature hex encoding: {e}"))
        })?;
        let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| {
            PartnerError::InvalidAssertion("Ed25519 signature must be exactly 64 bytes".to_owned())
        })?;
        let sig = Signature::from_bytes(&sig_arr);
        let jcs_bytes = signed.payload.to_jcs_bytes()?;
        vk.verify_strict(&jcs_bytes, &sig).map_err(|e| {
            PartnerError::InvalidAssertion(format!("Ed25519 signature verification failed: {e}"))
        })?;
        signed.payload.validate_bounds(now_secs)?;
        Ok(&signed.payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(now: i64) -> PartnerContextAssertion {
        PartnerContextAssertion {
            partner_firm_id: "org_firm".to_owned(),
            staff_id: "pst_1".to_owned(),
            staff_identity_id: "usr_1".to_owned(),
            staff_epoch: 1,
            assignment_epoch: 1,
            engagement_epoch: 1,
            target_org_id: "org_client".to_owned(),
            lane_role: ConveyorRole::BankOperator,
            mchd_guid: None,
            issued_at: now,
            expires_at: now + 30,
        }
    }

    #[test]
    fn honest_signature_verifies_and_is_bound_to_the_payload() {
        let sk = SigningKey::from_bytes(&[9u8; 32]);
        let signer = PartnerAssertionSigner::new("k1", sk).unwrap();
        let mut verifier = PartnerAssertionVerifier::new();
        verifier.register_key("k1", signer.verifying_key());
        let mut signed = signer.sign(payload(1_000)).unwrap();
        assert!(verifier.verify(&signed, 1_001).is_ok());
        signed.payload.target_org_id = "org_other".to_owned();
        assert!(verifier.verify(&signed, 1_001).is_err());
    }

    #[test]
    fn small_order_key_with_the_identity_signature_is_rejected() {
        // The identity point as public key and R = identity, S = 0 satisfies the plain Ed25519
        // equation for every message; only strict verification refuses such a weak key.
        let mut identity = [0u8; 32];
        identity[0] = 1;
        let weak_key = VerifyingKey::from_bytes(&identity).unwrap();
        let mut forged_sig = [0u8; 64];
        forged_sig[0] = 1;
        let mut verifier = PartnerAssertionVerifier::new();
        verifier.register_key("weak", weak_key);
        let forged = SignedPartnerAssertion {
            key_id: "weak".to_owned(),
            payload: payload(1_000),
            signature_hex: hex::encode(forged_sig),
        };
        assert!(verifier.verify(&forged, 1_001).is_err());
    }
}
