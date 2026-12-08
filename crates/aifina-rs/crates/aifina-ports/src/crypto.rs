//! Cryptography (`CryptoProvider`) and client-side GOST signing (`GostSignerPort`) ports (`v2/01 §5`).

use aifina_core::{PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::{BoxFuture, HumanActorProof};

/// Supported CAdES archival signature profiles (402-ФЗ detached-only law).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CadesLevel {
    /// Basic Electronic Signature (`0x01`).
    CadesBes,
    /// Timestamped signature (`0x05`; forbidden as final level upon OCSP failure).
    CadesT,
    /// Extended Long-Term signature Type 1 (`0x5d`).
    CadesXLongType1,
    /// Archival signature (`0xdd`, `archive-time-stamp-v3` + `ATSHashIndexV3`).
    CadesEA,
}

/// Request to create a detached qualified electronic signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignRequest {
    /// Target document prefixed ULID (`doc_...`).
    pub doc_id: PrefixedUlid,
    /// Streebog-256 (GOST R 34.11-2012) digest of the exact original payload bytes.
    pub payload_digest_streebog256: [u8; 32],
    /// Certificate SHA-1 or Streebog thumbprint hex.
    pub cert_thumbprint_sha1: String,
    /// Requested target CAdES level.
    pub target_level: CadesLevel,
    /// Optional RFC 3161 TSA server URL for `CadesT`/`CadesXLongType1`/`CadesEA`.
    pub tsa_url: Option<String>,
}

/// Detached CMS / CAdES signature container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CmsSignature {
    /// Raw DER-encoded CMS `ContentInfo` bytes.
    pub der_bytes: Vec<u8>,
    /// Archival 402-ФЗ invariant: MUST be `true` (detached signatures only).
    pub detached: bool,
    /// Achieved CAdES profile level.
    pub level: CadesLevel,
}

/// Cryptographic signature verification verdict produced by [`CryptoProvider`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationReport {
    /// Whether cryptographic verification and chain checks succeeded.
    pub valid: bool,
    /// Detected CAdES level of the signature.
    pub cades_level: CadesLevel,
    /// Provider-specific status code (`0` = OK).
    pub status_code: u32,
    /// Trusted RFC 3161 TSP generation timestamp in Unix epoch milliseconds.
    pub trusted_tsp_gen_time_ms: Option<i64>,
    /// Earliest TSA certificate `NotAfter` timestamp in Unix epoch milliseconds.
    pub min_tsa_cert_not_after_ms: Option<i64>,
    /// Signer INN extracted from X.509 subject.
    pub signer_inn: String,
    /// Optional signer SNILS extracted from X.509 subject.
    pub signer_snils: Option<String>,
    /// Hex-encoded X.509 certificate serial number.
    pub cert_serial_hex: String,
    /// Certified SKZI product name (e.g. `"CryptoPro CSP 5.0 R3"`).
    pub skzi_product: String,
    /// Certified SKZI version string.
    pub skzi_version: String,
}

/// Pure-Rust inspected CMS/X.509 metadata (`RustCrypto cms + x509-cert`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CmsMetadata {
    /// Streebog-256 thumbprint of the certificate identified by SignerInfo.
    #[serde(default)]
    pub signer_thumbprint: String,
    /// Streebog-256 over the SignerInfo signature value (preserved by enhancement).
    #[serde(default)]
    pub signature_value_digest: String,
    /// Digest algorithm OID string.
    pub digest_oid: String,
    /// Hex-encoded `messageDigest` signed attribute value.
    pub content_digest_hex: String,
    /// Whether `id-aa-signingCertificateV2` signed attribute is present.
    pub has_signing_cert_v2: bool,
    /// Whether CAdES-X Long Type 1 unsigned attributes (21..25) are present.
    pub has_cades_xlt1_attrs_21_to_25: bool,
    /// RFC 3161 generation time in the signature-time-stamp (.14) token.
    /// Trusted only after successful certified profile verification.
    #[serde(default)]
    pub t_sig_ms: Option<i64>,
    /// Embedded OCSP response in the revocation-values (.24) attribute.
    #[serde(default)]
    pub has_ocsp_response: bool,
    /// ATSHashIndexV3 in the archive timestamp token's signer attributes.
    #[serde(default)]
    pub has_ats_hash_index_v3: bool,
    /// Count of `archive-time-stamp-v3` attributes.
    pub archive_timestamp_v3_count: u32,
    /// TSA certificate expiration timestamps in Unix epoch milliseconds.
    pub tsa_cert_not_after_ms: Vec<i64>,
    /// Archive timestamp generation times in Unix epoch milliseconds.
    pub archive_gen_times_ms: Vec<i64>,
    /// Optional signer INN extracted from embedded certificate.
    pub signer_inn: Option<String>,
    /// Optional signer SNILS extracted from embedded certificate.
    pub signer_snils: Option<String>,
    /// Hex-encoded signer certificate serial number.
    pub cert_serial_hex: String,
}

impl CmsMetadata {
    /// Profile evidenced by inspection. Certificate and timestamp trust require SKZI verification.
    #[must_use]
    pub fn detected_level(&self) -> CadesLevel {
        if self.t_sig_ms.is_some() && self.has_cades_xlt1_attrs_21_to_25 && self.has_ocsp_response {
            if self.archive_timestamp_v3_count > 0 && self.has_ats_hash_index_v3 {
                CadesLevel::CadesEA
            } else {
                CadesLevel::CadesXLongType1
            }
        } else if self.t_sig_ms.is_some() {
            CadesLevel::CadesT
        } else {
            CadesLevel::CadesBes
        }
    }
}

/// Unified cryptographic provider port (`v2/01 §5` & Material #25 §2.1 exact signature).
pub trait CryptoProvider: Send + Sync {
    /// Creates a detached signature requiring verified [`HumanActorProof`].
    fn sign_detached(
        &self,
        req: SignRequest,
        proof: &HumanActorProof,
    ) -> Result<CmsSignature, ProblemDetails>;

    /// Verifies a detached CMS/CAdES signature over `payload`.
    fn verify_detached(
        &self,
        payload: &[u8],
        sig: &CmsSignature,
    ) -> Result<VerificationReport, ProblemDetails>;

    /// Enhances an existing detached signature up to `target` CAdES level.
    fn enhance_cades(
        &self,
        sig: &CmsSignature,
        target: CadesLevel,
    ) -> Result<CmsSignature, ProblemDetails>;

    /// Inspects CMS/X.509 metadata using pure Rust (`cms` + `x509-cert`).
    fn inspect_cms_metadata(&self, sig: &CmsSignature) -> Result<CmsMetadata, ProblemDetails>;
}

/// Client signing surface for GOST R 34.10-2012 QES (`GostSignerPort`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SigningSurface {
    /// Browser CryptoPro MV3 extension or local native bridge.
    WebMv3OrBridge,
    /// Desktop PKCS#11 FFI (e.g. Rutoken ECP 3.0).
    DesktopPkcs11Ffi,
    /// Mobile NFC token.
    MobileNfc,
    /// Asynchronous Gosklyuch mobile push (24h TTL).
    GosklyuchPush,
}

/// Summary of an available qualified GOST R 34.10-2012 certificate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GostCertificateSummary {
    /// Streebog (GOST R 34.11-2012) thumbprint hex.
    pub thumbprint_stribog: String,
    /// Certificate subject common name.
    pub subject_cn: String,
    /// Subject INN (10 or 12 digits).
    pub inn: String,
    /// Validity start in Unix epoch seconds.
    pub valid_from_epoch_seconds: i64,
    /// Validity end in Unix epoch seconds.
    pub valid_to_epoch_seconds: i64,
    /// Signing surface hosting this certificate.
    pub surface: SigningSurface,
}

/// One-time signing challenge JWS with surface-appropriate TTL (60s local, 24h Gosklyuch).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OneTimeSignChallenge {
    /// Unique challenge identifier.
    pub challenge_id: PrefixedUlid,
    /// Compact JWS challenge payload.
    pub jws_compact: String,
    /// Issue timestamp in Unix epoch seconds.
    pub issued_at_epoch_seconds: i64,
    /// Time-to-live in seconds (60s for local surfaces, 86400s for Gosklyuch).
    pub ttl_seconds: i64,
}

/// Detached CAdES-BES CMS signature produced by a hardware token / CSP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedCadesBesSignature {
    /// Raw detached CMS CAdES-BES bytes.
    pub cms_bytes: Vec<u8>,
    /// Certificate Streebog thumbprint used to sign.
    pub cert_thumbprint_stribog: String,
    /// Signing timestamp in Unix epoch seconds.
    pub signed_at_epoch_seconds: i64,
}

/// Port 1: Client-side GOST R 34.10-2012 `CAdES-BES` signing port (requires [`HumanActorProof`]).
pub trait GostSignerPort: Send + Sync {
    /// Lists available qualified GOST R 34.10-2012 (256/512) certificates.
    fn list_available_certificates(
        &self,
    ) -> BoxFuture<'_, Result<Vec<GostCertificateSummary>, ProblemDetails>>;

    /// Computes a detached CAdES-BES signature inside an unextractable hardware key.
    fn sign_detached_cades_bes<'a>(
        &'a self,
        cert_thumbprint_stribog: &'a str,
        exact_payload_bytes: &'a [u8],
        surface: SigningSurface,
        challenge_jws: &'a OneTimeSignChallenge,
        human_proof: &'a HumanActorProof,
    ) -> BoxFuture<'a, Result<DetachedCadesBesSignature, ProblemDetails>>;
}

/// Optional SKZI capability for adding an archive-time-stamp-v3 over the
/// exact original content and detached CMS, including prior timestamps.
pub trait ArchiveRestampPort: CryptoProvider {
    /// Verify the prior signature against `original`, then return a detached
    /// [`CadesLevel::CadesEA`] signature with a fresh verified timestamp.
    fn restamp_cades_ea(
        &self,
        original: &[u8],
        detached_cms: &CmsSignature,
    ) -> Result<CmsSignature, ProblemDetails>;
}
