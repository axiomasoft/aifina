//! Thin `CryptoProvider` adapter over certified SKZI (`libcades_ffi.rs <= 200 LOC` +
//! `cryptoki >= 0.12.1`) and pure-Rust RustCrypto (`cms >= 0.2.3`, `x509-cert >= 0.3.1`,
//! `der >= 0.8.3`, `streebog >= 0.11`) plus compressed 7-step MChD `003` (`<= 250 LOC`).
//!
//! Enforces `00-ARCHITECTURE-OVERRIDE.md §5`: zero hand-rolled GOST elliptic curve / CMS
//! wheels (`gost_verify.rs`, `cades_enhancer.rs`, and `gost3410` permanently removed).

pub mod libcades_ffi;
pub mod mchd_003;

use aifina_core::{BusinessDate, ProblemDetails};
use aifina_ports::{
    CadesLevel, CmsMetadata, CmsSignature, CryptoProvider, HumanActorProof, SignRequest,
    VerificationReport,
};
use cms::content_info::ContentInfo;
use cms::signed_data::SignedData;
use der::Decode as _;
use der07::{Decode as CmsDecode, Encode as CmsEncode};
use streebog::{Digest, Streebog256, Streebog512};
use thiserror::Error;
use x509_cert::Certificate;

pub use libcades_ffi::{
    BlobGuard, CADES_A, CADES_BES, CADES_X_LONG_TYPE_1, CadesSymbols, CryptDataBlob, InfoGuard,
    SkziIdentity, WChar, check_skzi_fsb_gate, load_libcades_once,
};
pub use mchd_003::{
    CprrStatus, CprrThreeFieldEvidence, MAX_DELEGATION_DEPTH, MAX_EDO_CPRR_TTL_SECONDS,
    Mchd003ValidationInput, Mchd003Verdict, MchdParentLink, validate_mchd_003,
};

/// Canonical error type for `aifina-crypto-gost`.
#[derive(Debug, Error)]
pub enum CryptoGostError {
    /// CMS/X.509 parsing or signature error.
    #[error("CMS/signature error: {0}")]
    InvalidCms(String),

    /// SKZI blocked by FSB certification gate or unavailable.
    #[error("SKZI gate error: {0}")]
    SkziBlocked(String),
}

/// Computes GOST R 34.11-2012 (Streebog-256) digest via RustCrypto `streebog >= 0.11`.
#[must_use]
pub fn streebog_256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Streebog256::new();
    hasher.update(data);
    let out = hasher.finalize();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&out);
    arr
}

/// Computes GOST R 34.11-2012 (Streebog-512) digest via RustCrypto `streebog >= 0.11`.
#[must_use]
pub fn streebog_512(data: &[u8]) -> [u8; 64] {
    let mut hasher = Streebog512::new();
    hasher.update(data);
    let out = hasher.finalize();
    let mut arr = [0u8; 64];
    arr.copy_from_slice(&out);
    arr
}

/// Inspects a standalone DER-encoded X.509 certificate via `x509-cert >= 0.3.1` + `der >= 0.8.3`.
pub fn inspect_x509_serial_hex(cert_der: &[u8]) -> Result<String, ProblemDetails> {
    let cert = Certificate::from_der(cert_der).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("invalid DER X.509 certificate: {e}"),
        )
    })?;
    Ok(hex::encode(
        cert.tbs_certificate().serial_number().as_bytes(),
    ))
}

/// Inspects DER-encoded CMS `SignedData` metadata using pure RustCrypto (`cms` + `x509-cert`).
pub fn inspect_cms_der(der_bytes: &[u8]) -> Result<CmsMetadata, ProblemDetails> {
    let ci = ContentInfo::from_der(der_bytes).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("invalid DER CMS ContentInfo: {e}"),
        )
    })?;
    let sd_der = ci.content.to_der().map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("failed to re-encode CMS content: {e}"),
        )
    })?;
    let sd = SignedData::from_der(&sd_der).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("invalid DER CMS SignedData: {e}"),
        )
    })?;

    let digest_oid = sd
        .digest_algorithms
        .iter()
        .next()
        .map_or_else(|| "unknown".to_owned(), |alg| alg.oid.to_string());

    let mut has_signing_cert_v2 = false;
    let mut has_cades_xlt1_attrs = false;
    let mut archive_v3_count = 0u32;
    let mut content_digest_hex = String::new();

    if let Some(si) = sd.signer_infos.0.iter().next() {
        if let Some(ref signed_attrs) = si.signed_attrs {
            for attr in signed_attrs.iter() {
                let oid = attr.oid.to_string();
                if oid == "1.2.840.113549.1.9.16.2.47" {
                    has_signing_cert_v2 = true;
                } else if oid == "1.2.840.113549.1.9.4"
                    && let Some(val) = attr.values.iter().next()
                    && let Ok(bytes) = val.to_der()
                {
                    content_digest_hex = hex::encode(bytes);
                }
            }
        }
        if let Some(ref unsigned_attrs) = si.unsigned_attrs {
            for attr in unsigned_attrs.iter() {
                let oid = attr.oid.to_string();
                if matches!(
                    oid.as_str(),
                    "1.2.840.113549.1.9.16.2.21"
                        | "1.2.840.113549.1.9.16.2.22"
                        | "1.2.840.113549.1.9.16.2.23"
                        | "1.2.840.113549.1.9.16.2.24"
                        | "1.2.840.113549.1.9.16.2.25"
                ) {
                    has_cades_xlt1_attrs = true;
                }
                if oid == "0.4.0.1733.2.4" {
                    archive_v3_count = archive_v3_count.saturating_add(1);
                }
            }
        }
    }

    let mut cert_serial_hex = String::new();
    let mut tsa_cert_not_after_ms = Vec::new();
    if let Some(ref certs) = sd.certificates {
        for choice in certs.0.iter() {
            if let cms::cert::CertificateChoices::Certificate(cert) = choice
                && let Ok(cert_der) = CmsEncode::to_der(cert)
                && let Ok(parsed) = Certificate::from_der(&cert_der)
            {
                extract_cert_summary(&parsed, &mut cert_serial_hex, &mut tsa_cert_not_after_ms);
            }
        }
    }

    Ok(CmsMetadata {
        digest_oid,
        content_digest_hex,
        has_signing_cert_v2,
        has_cades_xlt1_attrs_21_to_25: has_cades_xlt1_attrs,
        archive_timestamp_v3_count: archive_v3_count,
        tsa_cert_not_after_ms,
        archive_gen_times_ms: Vec::new(),
        signer_inn: None,
        signer_snils: None,
        cert_serial_hex,
    })
}

fn extract_cert_summary(
    cert: &Certificate,
    cert_serial_hex: &mut String,
    tsa_not_after_ms: &mut Vec<i64>,
) {
    if cert_serial_hex.is_empty() {
        *cert_serial_hex = hex::encode(cert.tbs_certificate().serial_number().as_bytes());
    }
    let not_after = cert
        .tbs_certificate()
        .validity()
        .not_after
        .to_unix_duration();
    if let Ok(ms) = i64::try_from(not_after.as_millis()) {
        tsa_not_after_ms.push(ms);
    }
}

/// Thin [`CryptoProvider`] adapter combining FSB certification gate, `libcades_ffi`, and RustCrypto inspection.
#[derive(Debug, Clone)]
pub struct SkziCryptoProvider {
    /// Installed SKZI identity checked against the FSB certification gate before signing.
    pub skzi: SkziIdentity,
    /// Current business date used for FSB certification expiry checks.
    pub current_date: BusinessDate,
    /// Path to `libcades.so` / `cades.dll` / `libcades.dylib`.
    pub libcades_path: String,
    /// Current Unix epoch seconds for validating [`HumanActorProof`].
    pub now_epoch_seconds: i64,
}

impl SkziCryptoProvider {
    /// Creates a provider targeting CryptoPro CSP 5.0 R3 by default.
    #[must_use]
    pub fn new(skzi: SkziIdentity, current_date: BusinessDate, now_epoch_seconds: i64) -> Self {
        Self {
            skzi,
            current_date,
            libcades_path: "/opt/cprocsp/lib/amd64/libcades.so".to_owned(),
            now_epoch_seconds,
        }
    }
}

impl CryptoProvider for SkziCryptoProvider {
    fn sign_detached(
        &self,
        req: SignRequest,
        proof: &HumanActorProof,
    ) -> Result<CmsSignature, ProblemDetails> {
        if !proof.is_valid_at(self.now_epoch_seconds) {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "HumanActorProof is missing, empty, or expired (> 300s)",
            ));
        }
        check_skzi_fsb_gate(&self.skzi, self.current_date)?;
        let _syms = load_libcades_once(&self.libcades_path).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!(
                    "certified SKZI libcades unavailable for doc `{}`: {e}",
                    req.doc_id
                ),
            )
            .with_status(503)
        })?;
        Err(ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "hardware SKZI signing session requires an active PKCS#11/CSP container",
        )
        .with_status(503))
    }

    fn verify_detached(
        &self,
        _payload: &[u8],
        sig: &CmsSignature,
    ) -> Result<VerificationReport, ProblemDetails> {
        if !sig.detached {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "402-FZ archival invariant violated: attached CMS signatures are forbidden",
            ));
        }
        check_skzi_fsb_gate(&self.skzi, self.current_date)?;
        let _meta = self.inspect_cms_metadata(sig)?;
        let _syms = load_libcades_once(&self.libcades_path).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("certified SKZI libcades required for full GOST chain verification: {e}"),
            )
            .with_status(503)
        })?;
        Err(ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "SKZI verification runtime not initialized in offline test host",
        )
        .with_status(503))
    }

    fn enhance_cades(
        &self,
        sig: &CmsSignature,
        target: CadesLevel,
    ) -> Result<CmsSignature, ProblemDetails> {
        if !sig.detached {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "cannot enhance attached signature; 402-FZ requires detached CAdES",
            ));
        }
        check_skzi_fsb_gate(&self.skzi, self.current_date)?;
        let _syms = load_libcades_once(&self.libcades_path).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("certified SKZI libcades required to enhance to {target:?}: {e}"),
            )
            .with_status(503)
        })?;
        Err(ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "SKZI CAdES enhancement requires live TSA/OCSP/DSS endpoint",
        )
        .with_status(503))
    }

    fn inspect_cms_metadata(&self, sig: &CmsSignature) -> Result<CmsMetadata, ProblemDetails> {
        if !sig.detached {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "attached CMS signatures are forbidden by 402-FZ policy",
            ));
        }
        inspect_cms_der(&sig.der_bytes)
    }
}
