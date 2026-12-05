//! Pure-Rust (`#![forbid(unsafe_code)]`) GOST R 34.10-2012 (256/512-bit) & GOST R 34.11-2012
//! ("Streebog") verification, detached `CAdES-BES` verification, server-side
//! `CAdES-X Long Type 1` / `CAdES-A` (`ATSHashIndexV3`) enhancement, and 7-step `MChD 003`
//! (`EMCHD_1`) historical crypto-semantic validator.
//!
//! Zero network I/O (`ADR-035`): trusted CA roots, TSP tokens, OCSP responses, and CPRR evidence
//! are supplied exclusively as byte slices from outside this crate. All secret key and digest
//! buffers implement `Zeroize` / `ZeroizeOnDrop`.

#![forbid(unsafe_code)]

pub mod cades_enhancer;
pub mod gost_verify;
pub mod mchd_003;

use thiserror::Error;

/// FFI-aligned success status (`AIFINA_RS_OK`).
pub const AIFINA_RS_OK: i32 = 0;
/// Invalid RFC 8785 JCS input (`AIFINA_RS_ERR_INVALID_JCS_INPUT`).
pub const AIFINA_RS_ERR_INVALID_JCS_INPUT: i32 = 3;
/// Invalid GOST R 34.10-2012 / Streebog signature or CMS/CAdES-BES container (`status 40`).
pub const AIFINA_RS_ERR_GOST_SIGNATURE_INVALID: i32 = 40;
/// Invalid RFC 3161 TSP, OCSP revocation proof, or archival timestamp (`status 41`).
pub const AIFINA_RS_ERR_CADES_TSP_OCSP_INVALID: i32 = 41;
/// Failed 7-step MChD 003 (`EMCHD_1`) validation (`status 42`).
pub const AIFINA_RS_ERR_MCHD_003_VALIDATION_FAILED: i32 = 42;

/// Canonical error type for `aifina-crypto-gost`.
#[derive(Debug, Error)]
pub enum CryptoGostError {
    /// GOST R 34.10-2012 signature, CMS structure, X.509 chain, or `signing-certificate-v2` failure.
    #[error("GOST signature invalid: {0}")]
    GostSignatureInvalid(String),

    /// RFC 3161 TSP `messageImprint` mismatch, invalid OCSP status, or incomplete CAdES profile.
    #[error("CAdES TSP/OCSP invalid: {0}")]
    CadesTspOcspInvalid(String),

    /// MChD 003 (`EMCHD_1`) 7-step validation failed or malformed XML.
    #[error("MChD 003 validation failed: {0}")]
    MchdValidationFailed(String),

    /// Invalid JCS/JSON input parameter.
    #[error("invalid crypto input: {0}")]
    InvalidInput(String),
}

impl CryptoGostError {
    /// Maps this error to its deterministic C11 FFI status code (`aifina_rs_ffi.h`).
    #[must_use]
    pub const fn ffi_status_code(&self) -> i32 {
        match self {
            Self::GostSignatureInvalid(_) => AIFINA_RS_ERR_GOST_SIGNATURE_INVALID,
            Self::CadesTspOcspInvalid(_) => AIFINA_RS_ERR_CADES_TSP_OCSP_INVALID,
            Self::MchdValidationFailed(_) => AIFINA_RS_ERR_MCHD_003_VALIDATION_FAILED,
            Self::InvalidInput(_) => AIFINA_RS_ERR_INVALID_JCS_INPUT,
        }
    }
}

pub use cades_enhancer::{
    CadesEnhancementAudit, CadesTargetProfile, EnhancedCadesResult, OcspCertStatus,
    TspOcspEvidenceBundle, build_rfc3161_timestamp_token_der, build_rfc3161_tst_info_der,
    build_rfc6960_ocsp_response_by_key_sha1_der, build_rfc6960_ocsp_response_der, enhance_cades,
};
pub use gost_verify::{
    GostCertExtensions, GostCurve, GostKeyPair, GostPublicKey, GostSecretKey, GostSubjectIdentity,
    VerifiedCadesBes, build_cades_bes_detached, build_gost_x509_cert,
    build_gost_x509_cert_with_ext, extract_subject_identity, streebog_256, streebog_512,
    verify_cades_bes_detached, verify_cert_chain_gost, verify_gost_digest_signature,
};
pub use mchd_003::{
    CprrStatus, CprrStatusEvidence, MchdCryptoVerdict, MchdDelegationLink, MchdStepResult,
    MchdValidationRequest, MchdVerdictKind, validate_mchd_003,
};
