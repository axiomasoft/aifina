//! Unified Standard Webhooks HMAC-SHA256 / Ed25519 verifier and Dual-DB replay guard.
//!
//! Implements Standard Webhooks (`webhook-id`, `webhook-timestamp`, `webhook-signature`)
//! verification with constant-time MAC checks, strict Ed25519 signature verification,
//! bounded clock-skew tolerance, and org-scoped replay protection persisted to
//! `integ_webhook_receipt` via [`aifina_ports::DualDbSqlTx`].

mod replay;

use aifina_core::{ProblemDetails, Redacted};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use ed25519_dalek::{Signature, VerifyingKey};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub use replay::{
    WebhookReplayOutcome, admit_webhook_once, purge_expired_webhook_receipts,
    record_webhook_receipt,
};

type HmacSha256 = Hmac<Sha256>;

/// Standard Webhooks unique event identifier header.
pub const WEBHOOK_ID_HEADER: &str = "webhook-id";
/// Standard Webhooks Unix epoch seconds timestamp header.
pub const WEBHOOK_TIMESTAMP_HEADER: &str = "webhook-timestamp";
/// Standard Webhooks signature list header (`v1,<b64>` / `v1a,<b64>`).
pub const WEBHOOK_SIGNATURE_HEADER: &str = "webhook-signature";

/// Default maximum timestamp clock skew (`±300s` per Standard Webhooks recommendation).
pub const DEFAULT_MAX_TIMESTAMP_SKEW_SEC: i64 = 300;
/// Default replay receipt retention window (`24h` in milliseconds).
pub const DEFAULT_REPLAY_RETENTION_MS: i64 = 86_400_000;
/// Default maximum accepted raw webhook payload (`4 MiB`).
pub const DEFAULT_MAX_PAYLOAD_BYTES: usize = 4 * 1024 * 1024;

/// Supported cryptographic signature schemes for inbound webhooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WebhookSignatureScheme {
    /// Standard Webhooks symmetric HMAC-SHA256 (`v1,<base64>`).
    HmacSha256,
    /// Standard Webhooks asymmetric Ed25519 (`v1a,<base64>`).
    Ed25519,
}

impl WebhookSignatureScheme {
    /// Canonical SQL/storage tag matching `integ_webhook_receipt.signature_scheme`.
    #[must_use]
    pub const fn as_storage_str(self) -> &'static str {
        match self {
            Self::HmacSha256 => "HMAC_SHA256",
            Self::Ed25519 => "ED25519",
        }
    }
}

/// Verification key configured for an inbound webhook provider (supports key rotation).
#[derive(Debug, Clone)]
pub enum WebhookVerificationKey {
    /// Shared secret for Standard Webhooks `v1` HMAC-SHA256 (`whsec_...` decoded bytes).
    HmacSha256(Redacted<Vec<u8>>),
    /// Pinned Ed25519 verifying key for Standard Webhooks `v1a` signatures.
    Ed25519 {
        /// Key identifier for diagnostics/rotation tracking.
        key_id: String,
        /// Pinned Ed25519 public key.
        verifying_key: VerifyingKey,
    },
}

impl WebhookVerificationKey {
    /// Decodes a Standard Webhooks `whsec_<base64>` (or raw standard base64) HMAC secret.
    pub fn from_whsec(encoded: &str) -> Result<Self, ProblemDetails> {
        let b64 = encoded.strip_prefix("whsec_").unwrap_or(encoded);
        let bytes = STANDARD
            .decode(b64.trim())
            .map_err(|_| auth_failed("invalid webhook secret encoding"))?;
        if bytes.len() < 16 {
            return Err(auth_failed("webhook secret must be at least 16 bytes"));
        }
        Ok(Self::HmacSha256(Redacted::new(bytes)))
    }

    /// Constructs a raw HMAC-SHA256 verification key.
    pub fn hmac_bytes(secret: Vec<u8>) -> Result<Self, ProblemDetails> {
        if secret.len() < 16 {
            return Err(auth_failed("webhook secret must be at least 16 bytes"));
        }
        Ok(Self::HmacSha256(Redacted::new(secret)))
    }

    /// Constructs an Ed25519 verification key.
    #[must_use]
    pub fn ed25519(key_id: impl Into<String>, verifying_key: VerifyingKey) -> Self {
        Self::Ed25519 {
            key_id: key_id.into(),
            verifying_key,
        }
    }
}

/// Verification policy applied by [`WebhookVerifier`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookVerificationPolicy {
    /// Maximum allowed absolute timestamp skew in seconds (`|now_sec - timestamp_sec|`).
    pub max_timestamp_skew_sec: i64,
    /// Maximum accepted raw payload size in bytes.
    pub max_payload_bytes: usize,
}

impl Default for WebhookVerificationPolicy {
    fn default() -> Self {
        Self {
            max_timestamp_skew_sec: DEFAULT_MAX_TIMESTAMP_SKEW_SEC,
            max_payload_bytes: DEFAULT_MAX_PAYLOAD_BYTES,
        }
    }
}

/// Unverified inbound webhook HTTP envelope.
#[derive(Debug, Clone, Copy)]
pub struct InboundWebhook<'a> {
    /// Configured provider / connector code (non-empty ASCII identifier).
    pub provider_code: &'a str,
    /// Value of `webhook-id` header.
    pub webhook_id: &'a str,
    /// Value of `webhook-timestamp` header (Unix epoch seconds).
    pub timestamp_sec: i64,
    /// Value of `webhook-signature` header (space-delimited `<version>,<base64>` entries).
    pub signature_header: &'a str,
    /// Exact raw HTTP request body bytes (verified before JSON parsing).
    pub payload: &'a [u8],
}

/// Cryptographic proof produced exclusively by [`WebhookVerifier::verify`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedWebhook {
    provider_code: String,
    webhook_id: String,
    timestamp_sec: i64,
    scheme: WebhookSignatureScheme,
    payload_sha256: String,
    idempotency_key: String,
}

impl VerifiedWebhook {
    /// Verified provider code.
    #[must_use]
    pub fn provider_code(&self) -> &str {
        &self.provider_code
    }

    /// Verified Standard Webhooks `webhook-id`.
    #[must_use]
    pub fn webhook_id(&self) -> &str {
        &self.webhook_id
    }

    /// Verified webhook timestamp in Unix epoch seconds.
    #[must_use]
    pub const fn timestamp_sec(&self) -> i64 {
        self.timestamp_sec
    }

    /// Signature scheme that authenticated this delivery.
    #[must_use]
    pub const fn scheme(&self) -> WebhookSignatureScheme {
        self.scheme
    }

    /// Lowercase hex SHA-256 digest of the exact raw payload bytes.
    #[must_use]
    pub fn payload_sha256(&self) -> &str {
        &self.payload_sha256
    }

    /// Deterministic idempotency key derived from `(provider_code, webhook_id)`.
    #[must_use]
    pub fn idempotency_key(&self) -> &str {
        &self.idempotency_key
    }
}

/// Unified Standard Webhooks verifier supporting HMAC-SHA256 (`v1`) and Ed25519 (`v1a`).
#[derive(Debug, Clone)]
pub struct WebhookVerifier {
    keys: Vec<WebhookVerificationKey>,
    policy: WebhookVerificationPolicy,
}

impl WebhookVerifier {
    /// Creates a verifier with the configured candidate keys and policy.
    pub fn new(
        keys: Vec<WebhookVerificationKey>,
        policy: WebhookVerificationPolicy,
    ) -> Result<Self, ProblemDetails> {
        if keys.is_empty() {
            return Err(auth_failed("webhook verifier requires at least one key"));
        }
        if policy.max_timestamp_skew_sec < 0 || policy.max_payload_bytes == 0 {
            return Err(invalid_input("invalid webhook verification policy"));
        }
        Ok(Self { keys, policy })
    }

    /// Builds the Standard Webhooks signing input `"{webhook_id}.{timestamp_sec}.{payload}"`.
    #[must_use]
    pub fn signing_input(webhook_id: &str, timestamp_sec: i64, payload: &[u8]) -> Vec<u8> {
        let prefix = format!("{webhook_id}.{timestamp_sec}.");
        let mut buf = Vec::with_capacity(prefix.len().saturating_add(payload.len()));
        buf.extend_from_slice(prefix.as_bytes());
        buf.extend_from_slice(payload);
        buf
    }

    /// Signs a Standard Webhooks HMAC-SHA256 header value (`v1,<base64>`).
    pub fn sign_hmac_header(
        secret: &[u8],
        webhook_id: &str,
        timestamp_sec: i64,
        payload: &[u8],
    ) -> Result<String, ProblemDetails> {
        let mut mac = HmacSha256::new_from_slice(secret)
            .map_err(|_| auth_failed("invalid HMAC key length"))?;
        mac.update(&Self::signing_input(webhook_id, timestamp_sec, payload));
        let tag = mac.finalize().into_bytes();
        Ok(format!("v1,{}", STANDARD.encode(tag)))
    }

    /// Verifies headers, clock skew, payload cap, and cryptographic signature.
    pub fn verify(
        &self,
        inbound: &InboundWebhook<'_>,
        now_sec: i64,
    ) -> Result<VerifiedWebhook, ProblemDetails> {
        if !is_valid_token(inbound.provider_code, 128) || !is_valid_token(inbound.webhook_id, 256) {
            return Err(auth_failed("missing or invalid webhook provider/id"));
        }
        if inbound.payload.len() > self.policy.max_payload_bytes {
            return Err(invalid_input("webhook payload exceeds configured size cap"));
        }
        let skew = now_sec
            .saturating_sub(inbound.timestamp_sec)
            .saturating_abs();
        if skew > self.policy.max_timestamp_skew_sec {
            return Err(auth_failed("webhook timestamp outside allowed skew window"));
        }

        let signing_bytes =
            Self::signing_input(inbound.webhook_id, inbound.timestamp_sec, inbound.payload);
        let mut matched_scheme = None;

        for entry in inbound.signature_header.split_whitespace() {
            let Some((version, sig_b64)) = entry.split_once(',') else {
                continue;
            };
            match version {
                "v1" => {
                    if let Ok(sig_bytes) = decode_sig(sig_b64)
                        && self.matches_hmac(&signing_bytes, &sig_bytes)
                    {
                        matched_scheme = Some(WebhookSignatureScheme::HmacSha256);
                        break;
                    }
                }
                "v1a" => {
                    if let Ok(sig_bytes) = decode_sig(sig_b64)
                        && let Ok(sig) = Signature::from_slice(&sig_bytes)
                        && self.matches_ed25519(&signing_bytes, &sig)
                    {
                        matched_scheme = Some(WebhookSignatureScheme::Ed25519);
                        break;
                    }
                }
                _ => {}
            }
        }

        let scheme = matched_scheme.ok_or_else(|| auth_failed("invalid webhook signature"))?;
        let payload_sha256 = hex::encode(Sha256::digest(inbound.payload));
        let idempotency_key = format!(
            "whk_{}",
            hex::encode(Sha256::digest(
                format!("{}:{}", inbound.provider_code, inbound.webhook_id).as_bytes()
            ))
        );

        Ok(VerifiedWebhook {
            provider_code: inbound.provider_code.to_owned(),
            webhook_id: inbound.webhook_id.to_owned(),
            timestamp_sec: inbound.timestamp_sec,
            scheme,
            payload_sha256,
            idempotency_key,
        })
    }

    fn matches_hmac(&self, signing_bytes: &[u8], provided: &[u8]) -> bool {
        for key in &self.keys {
            if let WebhookVerificationKey::HmacSha256(secret) = key
                && let Ok(mut mac) = HmacSha256::new_from_slice(secret.expose())
            {
                mac.update(signing_bytes);
                let expected = mac.finalize().into_bytes();
                if expected.as_slice().ct_eq(provided).into() {
                    return true;
                }
            }
        }
        false
    }

    fn matches_ed25519(&self, signing_bytes: &[u8], sig: &Signature) -> bool {
        self.keys.iter().any(|key| match key {
            WebhookVerificationKey::Ed25519 { verifying_key, .. } => {
                verifying_key.verify_strict(signing_bytes, sig).is_ok()
            }
            WebhookVerificationKey::HmacSha256(_) => false,
        })
    }
}

fn decode_sig(encoded: &str) -> Result<Vec<u8>, ()> {
    STANDARD
        .decode(encoded)
        .or_else(|_| URL_SAFE_NO_PAD.decode(encoded))
        .map_err(|_| ())
}

fn is_valid_token(val: &str, max_len: usize) -> bool {
    !val.trim().is_empty() && val.len() <= max_len && !val.chars().any(char::is_whitespace)
}

fn auth_failed(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.unauthenticated", detail).with_status(401)
}

pub(super) fn invalid_input(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail).with_status(422)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn verifies_standard_webhooks_hmac_and_ed25519_with_rotation_and_skew()
    -> Result<(), Box<dyn std::error::Error>> {
        let secret = b"0123456789abcdef0123456789abcdef";
        let whsec = format!("whsec_{}", STANDARD.encode(secret));
        let hmac_key = WebhookVerificationKey::from_whsec(&whsec)?;

        let signing_key = SigningKey::from_bytes(&[7_u8; 32]);
        let ed_key = WebhookVerificationKey::ed25519("k1", signing_key.verifying_key());

        let verifier =
            WebhookVerifier::new(vec![hmac_key, ed_key], WebhookVerificationPolicy::default())?;

        let payload = br#"{"event":"settled","amount":"1000"}"#;
        let ts = 1_770_000_000_i64;
        let hmac_sig = WebhookVerifier::sign_hmac_header(secret, "msg_01", ts, payload)?;
        let multi_header = format!("v1,AAAA {hmac_sig}");
        let verified = verifier.verify(
            &InboundWebhook {
                provider_code: "bank_gateway",
                webhook_id: "msg_01",
                timestamp_sec: ts,
                signature_header: &multi_header,
                payload,
            },
            ts + 120,
        )?;
        assert_eq!(verified.scheme(), WebhookSignatureScheme::HmacSha256);
        assert_eq!(verified.payload_sha256().len(), 64);

        // Skew outside +/-300s is rejected.
        assert!(
            verifier
                .verify(
                    &InboundWebhook {
                        provider_code: "bank_gateway",
                        webhook_id: "msg_01",
                        timestamp_sec: ts,
                        signature_header: &hmac_sig,
                        payload,
                    },
                    ts + 301,
                )
                .is_err()
        );

        // Ed25519 v1a verification succeeds and tampered body fails.
        let signing_input = WebhookVerifier::signing_input("msg_02", ts, payload);
        let ed_sig = signing_key.sign(&signing_input);
        let ed_header = format!("v1a,{}", STANDARD.encode(ed_sig.to_bytes()));
        let verified_ed = verifier.verify(
            &InboundWebhook {
                provider_code: "commerce_hub",
                webhook_id: "msg_02",
                timestamp_sec: ts,
                signature_header: &ed_header,
                payload,
            },
            ts,
        )?;
        assert_eq!(verified_ed.scheme(), WebhookSignatureScheme::Ed25519);

        assert!(
            verifier
                .verify(
                    &InboundWebhook {
                        provider_code: "commerce_hub",
                        webhook_id: "msg_02",
                        timestamp_sec: ts,
                        signature_header: &ed_header,
                        payload: br#"{"event":"tampered"}"#,
                    },
                    ts,
                )
                .is_err()
        );
        Ok(())
    }
}
