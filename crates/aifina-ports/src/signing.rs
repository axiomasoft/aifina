//! Domain-neutral document signing, WYSIWYS SAS intent, CAdES upgrade, archival restamp,
//! and mandate verification contracts (`0` country tokens, `0` runtime/HTTP/DB deps).

use std::collections::BTreeMap;

use aifina_core::{ActorId, OrgId, PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::crypto::{CadesLevel, CmsSignature};
use crate::{BoxFuture, HumanActorProof};

/// Canonical TTL for a [`SigningIntentEnvelope`] (120 seconds hard cap).
pub const SIGNING_INTENT_MAX_TTL_SECONDS: i64 = 120;

/// Local client bridge transport used to present the WYSIWYS signing intent to the operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SigningBridgeTransport {
    /// Browser Native Messaging host (preferred transport).
    NativeMessaging,
    /// Authenticated `127.0.0.1` loopback fallback requiring explicit 4-digit SAS confirmation.
    LoopbackHttpFallback,
}

/// Human-readable WYSIWYS metadata displayed by the signing bridge before key release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SigningDisplayMetadata {
    /// Target document prefixed ULID (`doc_...` or domain entity ID).
    pub document_id: PrefixedUlid,
    /// Domain-neutral document type key (e.g. `"primary_document"`, `"tax_return"`).
    pub document_type: String,
    /// Concise human-readable title rendered on the confirmation screen.
    pub title: String,
    /// Optional counterparty display label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counterparty_label: Option<String>,
    /// Ordered key-value display lines (e.g. date, total formatted money, currency).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub summary_fields: BTreeMap<String, String>,
}

/// Server-signed WYSIWYS signing intent envelope (`<= 120s` TTL + 4-digit SAS contract).
///
/// Delivered to the local Native Messaging host or `127.0.0.1` loopback fallback so the
/// operator visually confirms the exact canonical payload and 4-digit SAS code before signing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SigningIntentEnvelope {
    /// Unique signing intent identifier.
    pub intent_id: PrefixedUlid,
    /// Organization scope (`org_...`).
    pub org_id: OrgId,
    /// Authenticated human actor requesting the signature (`usr_...`).
    pub actor_id: ActorId,
    /// Canonical RFC 8785 JCS payload bound to this signing intent.
    pub canonical_payload_jcs: String,
    /// Lowercase SHA-256 hex digest (64 chars) of the exact payload bytes to be signed.
    pub payload_sha256_hex: String,
    /// Structured WYSIWYS metadata rendered to the human operator.
    pub metadata: SigningDisplayMetadata,
    /// Issuance timestamp in Unix epoch seconds.
    pub issued_at_epoch_seconds: i64,
    /// Strict lifetime in seconds (`1..=120`).
    pub ttl_seconds: i64,
    /// Client bridge transport channel (`native_messaging` or `loopback_http_fallback`).
    pub transport: SigningBridgeTransport,
    /// Four-digit decimal Short Authentication String (`"0000"..="9999"`) for WYSIWYS check.
    pub sas_code: String,
    /// Server Ed25519 signing key identifier.
    pub server_key_id: String,
    /// Base64-encoded server Ed25519 signature over the canonical intent fields.
    pub server_ed25519_sig_base64: String,
}

impl SigningIntentEnvelope {
    /// Validates structural, TTL (`<= 120s`), and 4-digit SAS invariants against `now_epoch_seconds`.
    pub fn validate(&self, now_epoch_seconds: i64) -> Result<(), ProblemDetails> {
        let invalid = |detail: &str| {
            ProblemDetails::from_code("aifina.signing.invalid_intent", detail).with_status(422)
        };
        if self.canonical_payload_jcs.trim().is_empty() {
            return Err(invalid("canonical_payload_jcs must not be empty"));
        }
        if self.payload_sha256_hex.len() != 64
            || !self
                .payload_sha256_hex
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid("payload_sha256_hex must be 64 hexadecimal chars"));
        }
        if !is_valid_sas_code(&self.sas_code) {
            return Err(invalid("sas_code must be exactly 4 ASCII decimal digits"));
        }
        if self.server_key_id.trim().is_empty() || self.server_ed25519_sig_base64.trim().is_empty()
        {
            return Err(invalid("server Ed25519 signature and key id are required"));
        }
        if self.ttl_seconds <= 0 || self.ttl_seconds > SIGNING_INTENT_MAX_TTL_SECONDS {
            return Err(invalid("signing intent TTL must be in 1..=120 seconds"));
        }
        let expires_at = self
            .issued_at_epoch_seconds
            .saturating_add(self.ttl_seconds);
        if now_epoch_seconds < self.issued_at_epoch_seconds || now_epoch_seconds > expires_at {
            return Err(ProblemDetails::from_code(
                "aifina.signing.intent_expired",
                "signing intent is outside its 120s validity window",
            )
            .with_status(409));
        }
        Ok(())
    }

    /// Confirms that the operator-entered 4-digit SAS matches this intent's WYSIWYS SAS code.
    pub fn verify_sas_confirmation(&self, confirmed_sas: &str) -> Result<(), ProblemDetails> {
        if is_valid_sas_code(confirmed_sas) && confirmed_sas == self.sas_code {
            Ok(())
        } else {
            Err(ProblemDetails::from_code(
                "aifina.signing.sas_mismatch",
                "4-digit WYSIWYS SAS confirmation code mismatch",
            )
            .with_status(403))
        }
    }
}

/// Returns `true` iff `code` is a 4-digit ASCII decimal SAS string (`"0000"..="9999"`).
#[must_use]
pub fn is_valid_sas_code(code: &str) -> bool {
    code.len() == 4 && code.bytes().all(|b| b.is_ascii_digit())
}

/// Domain-neutral signing certificate summary exposed by [`DocumentSigningPort`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SigningCertificateDescriptor {
    /// Hex-encoded certificate thumbprint.
    pub thumbprint_hex: String,
    /// Subject common name.
    pub subject_cn: String,
    /// Optional subject tax/organization identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_tax_id: Option<String>,
    /// Public key algorithm OID.
    pub algorithm_oid: String,
    /// Validity start in Unix epoch seconds.
    pub valid_from_epoch_seconds: i64,
    /// Validity end in Unix epoch seconds.
    pub valid_to_epoch_seconds: i64,
}

/// Detached signature artifact returned by [`DocumentSigningPort::sign_intent`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedSignatureArtifact {
    /// Intent identifier bound to this signature.
    pub intent_id: PrefixedUlid,
    /// Detached CMS / CAdES signature bytes and profile.
    pub signature: CmsSignature,
    /// Certificate thumbprint used to produce `signature`.
    pub signer_cert_thumbprint: String,
    /// Signature creation timestamp in Unix epoch seconds.
    pub signed_at_epoch_seconds: i64,
}

/// Server-side request to upgrade a detached `CAdES-BES` signature to `CAdES-X Long Type 1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureUpgradeRequest {
    /// Signing intent identifier for audit correlation.
    pub intent_id: PrefixedUlid,
    /// SHA-256 hex digest of the exact original payload bytes.
    pub original_payload_sha256_hex: String,
    /// Detached `CAdES-BES` signature to upgrade.
    pub bes_signature: CmsSignature,
    /// Target CAdES archival profile (typically [`CadesLevel::CadesXLongType1`]).
    pub target_level: CadesLevel,
    /// Optional RFC 3161 TSA server URL override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tsa_url: Option<String>,
}

/// Outcome of upgrading a detached `CAdES-BES` signature to `CAdES-X Long Type 1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureUpgradeResult {
    /// Upgraded detached signature container.
    pub upgraded_signature: CmsSignature,
    /// Trusted RFC 3161 TSP generation timestamp in Unix epoch milliseconds.
    pub trusted_tsp_gen_time_ms: i64,
    /// Earliest TSA certificate `NotAfter` timestamp in Unix epoch milliseconds.
    pub min_tsa_cert_not_after_ms: i64,
    /// Whether an OCSP revocation response is embedded in the upgraded container.
    pub ocsp_embedded: bool,
}

/// Request to apply a fresh archival timestamp (`CAdES-E-A`) over an existing signed document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureRestampRequest {
    /// Target document prefixed ULID.
    pub document_id: PrefixedUlid,
    /// Exact original document payload bytes.
    pub original_payload_bytes: Vec<u8>,
    /// Prior detached signature container to restamp.
    pub prior_signature: CmsSignature,
    /// Optional RFC 3161 TSA endpoint override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tsa_url: Option<String>,
}

/// Domain-neutral request to verify a delegated signing mandate / machine-readable PoA.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MandateVerificationRequest {
    /// Owning organization identifier.
    pub org_id: OrgId,
    /// External mandate identifier (e.g. UUID).
    pub mandate_id: String,
    /// Raw canonical mandate document bytes (XML/JSON).
    pub mandate_payload_bytes: Vec<u8>,
    /// Detached signature bytes over `mandate_payload_bytes`.
    pub mandate_signature_bytes: Vec<u8>,
    /// Representative / signer tax identifier.
    pub signer_tax_id: String,
    /// Principal organization tax identifier.
    pub principal_tax_id: String,
    /// Authority codes required for the attempted action.
    pub required_authority_codes: Vec<String>,
    /// Evaluation timestamp in Unix epoch seconds.
    pub evaluated_at_epoch_seconds: i64,
}

/// Structured mandate verification verdict returned by [`MandateVerifierPort`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MandateVerificationVerdict {
    /// `true` iff cryptographic chain, principal match, authority scope, and revocation checks pass.
    pub valid: bool,
    /// Verified mandate identifier.
    pub mandate_id: String,
    /// `true` if the mandate was revoked as of evaluation time.
    pub revoked: bool,
    /// Optional mandate expiration timestamp in Unix epoch seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_epoch_seconds: Option<i64>,
    /// Authority codes granted by the mandate.
    pub granted_authority_codes: Vec<String>,
    /// SHA-256 hex digest of canonical verification evidence.
    pub evidence_sha256_hex: String,
    /// Human-readable refusal reason when `valid == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal_reason: Option<String>,
}

/// Domain-neutral document signing port enforcing [`HumanActorProof`] and WYSIWYS SAS confirmation.
pub trait DocumentSigningPort: Send + Sync {
    /// Lists signing certificates available for `org_id`.
    fn list_certificates<'a>(
        &'a self,
        org_id: &'a OrgId,
    ) -> BoxFuture<'a, Result<Vec<SigningCertificateDescriptor>, ProblemDetails>>;

    /// Signs `intent` after verifying `sas_confirmed` and [`HumanActorProof`].
    fn sign_intent<'a>(
        &'a self,
        intent: &'a SigningIntentEnvelope,
        cert_thumbprint: &'a str,
        sas_confirmed: &'a str,
        proof: &'a HumanActorProof,
    ) -> BoxFuture<'a, Result<DetachedSignatureArtifact, ProblemDetails>>;
}

/// Server-side seam upgrading detached `CAdES-BES` signatures to `CAdES-X Long Type 1`.
pub trait SignatureUpgradePort: Send + Sync {
    /// Enhances a detached `CAdES-BES` signature with TSP timestamp and OCSP revocation values.
    fn upgrade_bes_to_xlt1<'a>(
        &'a self,
        request: &'a SignatureUpgradeRequest,
    ) -> BoxFuture<'a, Result<SignatureUpgradeResult, ProblemDetails>>;
}

/// Archival signature restamp seam (`CAdES-E-A` / `archive-time-stamp-v3`).
pub trait SignatureRestampPort: Send + Sync {
    /// Verifies `request.prior_signature` against `original_payload_bytes` and appends a fresh archive timestamp.
    fn restamp_signature<'a>(
        &'a self,
        request: &'a SignatureRestampRequest,
    ) -> BoxFuture<'a, Result<CmsSignature, ProblemDetails>>;
}

/// Domain-neutral delegated signing mandate verifier port.
pub trait MandateVerifierPort: Send + Sync {
    /// Verifies mandate authenticity, scope, validity window, and revocation status.
    fn verify_mandate<'a>(
        &'a self,
        request: &'a MandateVerificationRequest,
    ) -> BoxFuture<'a, Result<MandateVerificationVerdict, ProblemDetails>>;
}

#[cfg(test)]
mod tests {
    use aifina_core::canonicalize_jcs_string;

    use super::*;

    fn sample_intent() -> Result<SigningIntentEnvelope, Box<dyn std::error::Error>> {
        Ok(SigningIntentEnvelope {
            intent_id: PrefixedUlid::parse("doc_01J00000000000000000000001")?,
            org_id: OrgId::parse("org_01J00000000000000000000001")?,
            actor_id: ActorId::parse("usr_01J00000000000000000000001")?,
            canonical_payload_jcs: r#"{"amount":{"currency":"USD","minor":"1000"}}"#.to_owned(),
            payload_sha256_hex: "a".repeat(64),
            metadata: SigningDisplayMetadata {
                document_id: PrefixedUlid::parse("doc_01J00000000000000000000001")?,
                document_type: "invoice".to_owned(),
                title: "Invoice #101".to_owned(),
                counterparty_label: Some("Acme Corp".to_owned()),
                summary_fields: BTreeMap::from([("total".to_owned(), "10.00 USD".to_owned())]),
            },
            issued_at_epoch_seconds: 1_700_000_000,
            ttl_seconds: SIGNING_INTENT_MAX_TTL_SECONDS,
            transport: SigningBridgeTransport::LoopbackHttpFallback,
            sas_code: "4829".to_owned(),
            server_key_id: "srv-ed25519-01".to_owned(),
            server_ed25519_sig_base64: "c2lnbmF0dXJl".to_owned(),
        })
    }

    #[test]
    fn signing_intent_enforces_120s_ttl_sas_and_jcs_roundtrip()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut intent = sample_intent()?;
        assert!(intent.validate(1_700_000_060).is_ok());
        assert!(intent.verify_sas_confirmation("4829").is_ok());
        assert!(intent.verify_sas_confirmation("0000").is_err());

        let jcs = canonicalize_jcs_string(&intent)?;
        let decoded: SigningIntentEnvelope = serde_json::from_str(&jcs)?;
        assert_eq!(decoded, intent);

        assert!(intent.validate(1_700_000_121).is_err());

        intent.ttl_seconds = 121;
        assert!(intent.validate(1_700_000_010).is_err());

        intent.ttl_seconds = 120;
        intent.sas_code = "48a9".to_owned();
        assert!(intent.validate(1_700_000_010).is_err());
        Ok(())
    }
}
