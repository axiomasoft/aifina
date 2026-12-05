//! Server-side `Split CAdES Enhancement` (`ADR-035`): verifies client detached `CAdES-BES`
//! signatures and enhances them with RFC 3161 TSP + OCSP revocation proofs into archival
//! `CAdES-X Long Type 1` (`profile == 1`) and `CAdES-A` (`ATSHashIndexV3` Streebog-256,
//! `profile == 2`) DER containers.
//!
//! Zero network I/O: TSP tokens, OCSP proofs, and AIA chain certificates are passed in via
//! `TspOcspEvidenceBundle`. Partial profiles are strictly rejected (no silent downgrade to CAdES-T).

use std::time::Duration;

use cms::content_info::ContentInfo;
use der::asn1::{GeneralizedTime, OctetString, SetOfVec, Uint};
use der::{Any, Decode, Encode, Sequence};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use x509_cert::attr::Attribute;
use x509_cert::spki::AlgorithmIdentifierOwned;

use crate::CryptoGostError;
use crate::gost_verify::{
    OID_ID_SIGNED_DATA, OID_STREEBOG_256, OID_STREEBOG_512, parse_oid, streebog_256, streebog_512,
    verify_cades_bes_detached,
};

// ============================================================================
// CAdES-X Long Type 1 & CAdES-A Unsigned Attribute OIDs (ETSI EN 319 122-1)
// ============================================================================

/// `id-aa-ets-signatureTimeStampToken`: `1.2.840.113549.1.9.16.2.14`.
pub const OID_SIGNATURE_TIMESTAMP_TOKEN: &str = "1.2.840.113549.1.9.16.2.14";
/// `id-aa-ets-certificateRefs`: `1.2.840.113549.1.9.16.2.21`.
pub const OID_COMPLETE_CERT_REFS: &str = "1.2.840.113549.1.9.16.2.21";
/// `id-aa-ets-revocationRefs`: `1.2.840.113549.1.9.16.2.22`.
pub const OID_COMPLETE_REVOCATION_REFS: &str = "1.2.840.113549.1.9.16.2.22";
/// `id-aa-ets-certValues`: `1.2.840.113549.1.9.16.2.23`.
pub const OID_CERT_VALUES: &str = "1.2.840.113549.1.9.16.2.23";
/// `id-aa-ets-revocationValues`: `1.2.840.113549.1.9.16.2.24`.
pub const OID_REVOCATION_VALUES: &str = "1.2.840.113549.1.9.16.2.24";
/// `id-aa-ets-escTimeStamp`: `1.2.840.113549.1.9.16.2.25`.
pub const OID_ESC_TIMESTAMP: &str = "1.2.840.113549.1.9.16.2.25";
/// `id-aa-ets-archiveTimestampV3`: `1.2.840.113549.1.9.16.2.48`.
pub const OID_ARCHIVE_TIMESTAMP_V3: &str = "1.2.840.113549.1.9.16.2.48";
/// `id-aa-ATSHashIndex-v3` (ETSI EN 319 122-1): `0.4.0.1733.2.5`.
pub const OID_ATS_HASH_INDEX_V3: &str = "0.4.0.1733.2.5";
/// RFC 3161 default TSA policy OID used in synthetic offline tokens: `1.2.643.7.1.0.2`.
pub const OID_DEFAULT_TSA_POLICY: &str = "1.2.643.7.1.0.2";

/// Target archival profile (`AifinaRsCadesProfile`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum CadesTargetProfile {
    /// Initial TSP + OCSP + CertValues + RevocationValues + EscTimeStamp (`1`).
    CadesXLongType1 = 1,
    /// Periodic archival restamping with `archive-time-stamp-v3` / `ATSHashIndexV3` (`2`).
    CadesAArchiveV3 = 2,
}

impl CadesTargetProfile {
    /// Decodes from C11 FFI `uint8_t target_profile`.
    pub fn from_u8(val: u8) -> Result<Self, CryptoGostError> {
        match val {
            1 => Ok(Self::CadesXLongType1),
            2 => Ok(Self::CadesAArchiveV3),
            other => Err(CryptoGostError::InvalidInput(format!(
                "unsupported CAdES target_profile {other} (expected 1 or 2)"
            ))),
        }
    }
}

/// OCSP certificate revocation status (RFC 6960).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OcspCertStatus {
    /// Certificate valid at `T_sig` (`0`).
    Good = 0,
    /// Certificate revoked (`1`).
    Revoked = 1,
    /// Responder has no knowledge of certificate (`2`).
    Unknown = 2,
}

/// RFC 3161 `MessageImprint` ASN.1 DER structure.
#[derive(Clone, Debug, PartialEq, Eq, Sequence)]
struct Rfc3161MessageImprint {
    hash_algorithm: AlgorithmIdentifierOwned,
    hashed_message: OctetString,
}

/// RFC 3161 `TSTInfo` ASN.1 DER structure.
#[derive(Clone, Debug, PartialEq, Eq, Sequence)]
struct Rfc3161TstInfo {
    version: Uint,
    policy: der::asn1::ObjectIdentifier,
    message_imprint: Rfc3161MessageImprint,
    serial_number: Uint,
    gen_time: GeneralizedTime,
}

/// Compact DER-encoded OCSP proof (`certStatus`, `certHash`, `producedAt`, `thisUpdate`,
/// `nextUpdate`).
#[derive(Clone, Debug, PartialEq, Eq, Sequence)]
struct OcspEvidenceDer {
    status_code: Uint,
    cert_hash: OctetString,
    produced_at: GeneralizedTime,
    this_update: GeneralizedTime,
    next_update: GeneralizedTime,
}

/// ETSI EN 319 122-1 `ATSHashIndexV3` ASN.1 DER structure.
#[derive(Clone, Debug, PartialEq, Eq, Sequence)]
struct AtsHashIndexV3Der {
    hash_ind_algorithm: AlgorithmIdentifierOwned,
    certificates_hash_index: Vec<OctetString>,
    crls_hash_index: Vec<OctetString>,
    unsigned_attrs_hash_index: Vec<OctetString>,
}

/// Externally fetched TSP/OCSP/AIA bundle supplied as hex-encoded DER slices (`0` network I/O).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TspOcspEvidenceBundle {
    /// Hex-encoded RFC 3161 `TSTInfo` DER for `signature-time-stamp` (`messageImprint == Streebog256(signatureValue)`).
    pub signature_tsp_der_hex: String,
    /// Hex-encoded OCSP proof DER (`CertStatus::Good` at `T_sig`).
    pub ocsp_response_der_hex: String,
    /// Hex-encoded AIA certificate chain DERs (max 8 links per `ADR-035`).
    #[serde(default)]
    pub chain_certs_der_hex: Vec<String>,
    /// Hex-encoded RFC 3161 `TSTInfo` DER for `id-aa-ets-escTimeStamp` (`.25`).
    pub esc_tsp_der_hex: String,
    /// Optional hex-encoded RFC 3161 `TSTInfo` DER for `archive-time-stamp-v3` (required for `CadesAArchiveV3`).
    #[serde(default)]
    pub archive_tsp_der_hex: Option<String>,
}

/// Deterministic JCS audit summary returned alongside the enhanced DER container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CadesEnhancementAudit {
    /// Target profile produced (`CadesXLongType1` or `CadesAArchiveV3`).
    pub profile: CadesTargetProfile,
    /// Trusted signing time `T_sig` from RFC 3161 `signature-time-stamp` (Unix seconds).
    pub t_sig_unix: u64,
    /// Archive timestamp `genTime` when `CadesAArchiveV3` was produced.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_ts_unix: Option<u64>,
    /// OCSP certificate status verified at `T_sig`.
    pub ocsp_status: OcspCertStatus,
    /// Lowercase hex Streebog digest of the untouched raw document bytes.
    pub content_digest_hex: String,
    /// Lowercase hex Streebog-256 of the enhanced signature value.
    pub signature_imprint_hex: String,
    /// Lowercase hex Streebog-256 of `ATSHashIndexV3` when `CadesAArchiveV3` was produced.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ats_hash_index_v3_hex: Option<String>,
    /// Number of unsigned attributes packed into the output DER container.
    pub unsigned_attr_count: usize,
    /// Embedded AIA chain certificate count.
    pub chain_cert_count: usize,
}

/// Output of `enhance_cades`: both archival DER container and JCS audit report.
#[derive(Debug, Clone)]
pub struct EnhancedCadesResult {
    /// Enhanced CMS `ContentInfo` (`SignedData`) DER bytes.
    pub enhanced_cades_der: Vec<u8>,
    /// Canonical audit summary.
    pub audit: CadesEnhancementAudit,
}

/// Builds a standards-compliant RFC 3161 `TSTInfo` DER payload (Streebog-256 imprint + `genTime`).
pub fn build_rfc3161_tst_info_der(
    hashed_message: &[u8],
    serial: u64,
    gen_time_unix: u64,
) -> Result<Vec<u8>, CryptoGostError> {
    let hash_oid = match hashed_message.len() {
        32 => OID_STREEBOG_256,
        64 => OID_STREEBOG_512,
        other => {
            return Err(CryptoGostError::CadesTspOcspInvalid(format!(
                "unsupported TSP imprint digest length {other}"
            )));
        }
    };
    let tst = Rfc3161TstInfo {
        version: Uint::new(&[1]).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("TSTInfo version encode error: {e}"))
        })?,
        policy: parse_oid(OID_DEFAULT_TSA_POLICY)?,
        message_imprint: Rfc3161MessageImprint {
            hash_algorithm: AlgorithmIdentifierOwned {
                oid: parse_oid(hash_oid)?,
                parameters: None,
            },
            hashed_message: OctetString::new(hashed_message.to_vec()).map_err(|e| {
                CryptoGostError::CadesTspOcspInvalid(format!("TSTInfo imprint encode error: {e}"))
            })?,
        },
        serial_number: Uint::new(&serial.to_be_bytes()).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("TSTInfo serial encode error: {e}"))
        })?,
        gen_time: GeneralizedTime::from_unix_duration(Duration::from_secs(gen_time_unix)).map_err(
            |e| CryptoGostError::CadesTspOcspInvalid(format!("TSTInfo genTime error: {e}")),
        )?,
    };
    tst.to_der()
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("TSTInfo DER encode error: {e}")))
}

/// Builds a DER-encoded OCSP certificate status evidence object bound to `signer_cert_der`.
pub fn build_ocsp_evidence_der(
    signer_cert_der: &[u8],
    status: OcspCertStatus,
    produced_at_unix: u64,
    this_update_unix: u64,
    next_update_unix: u64,
) -> Result<Vec<u8>, CryptoGostError> {
    let cert_hash = streebog_256(signer_cert_der);
    let ev = OcspEvidenceDer {
        status_code: Uint::new(&[status as u8]).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("OCSP status encode error: {e}"))
        })?,
        cert_hash: OctetString::new(cert_hash.to_vec()).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("OCSP certHash encode error: {e}"))
        })?,
        produced_at: GeneralizedTime::from_unix_duration(Duration::from_secs(produced_at_unix))
            .map_err(|e| {
                CryptoGostError::CadesTspOcspInvalid(format!("OCSP producedAt error: {e}"))
            })?,
        this_update: GeneralizedTime::from_unix_duration(Duration::from_secs(this_update_unix))
            .map_err(|e| {
                CryptoGostError::CadesTspOcspInvalid(format!("OCSP thisUpdate error: {e}"))
            })?,
        next_update: GeneralizedTime::from_unix_duration(Duration::from_secs(next_update_unix))
            .map_err(|e| {
                CryptoGostError::CadesTspOcspInvalid(format!("OCSP nextUpdate error: {e}"))
            })?,
    };
    ev.to_der()
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP DER encode error: {e}")))
}

/// Computes the expected ESC timestamp imprint over `(signatureValue || sigTsp || certRefs || revRefs)`
/// using Streebog-256.
#[must_use]
pub fn compute_esc_timestamp_imprint(
    signature_value: &[u8],
    sig_tsp_der: &[u8],
    cert_refs_der: &[u8],
    rev_refs_der: &[u8],
) -> [u8; 32] {
    let mut buf = Vec::with_capacity(
        signature_value.len() + sig_tsp_der.len() + cert_refs_der.len() + rev_refs_der.len(),
    );
    buf.extend_from_slice(signature_value);
    buf.extend_from_slice(sig_tsp_der);
    buf.extend_from_slice(cert_refs_der);
    buf.extend_from_slice(rev_refs_der);
    streebog_256(&buf)
}

/// Computes `ATSHashIndexV3` Streebog-256 imprint for `CAdES-A` archival restamping (`profile == 2`).
pub fn compute_ats_hash_index_v3_imprint(
    content_bytes: &[u8],
    certs_der: &[Vec<u8>],
    revocation_der: &[u8],
    unsigned_attrs_der: &[Vec<u8>],
) -> Result<(Vec<u8>, [u8; 32]), CryptoGostError> {
    let mut cert_hashes = Vec::with_capacity(certs_der.len());
    for c in certs_der {
        cert_hashes.push(OctetString::new(streebog_256(c).to_vec()).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("ATSHashIndex cert hash error: {e}"))
        })?);
    }
    let crl_hashes = vec![
        OctetString::new(streebog_256(revocation_der).to_vec()).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("ATSHashIndex crl hash error: {e}"))
        })?,
    ];
    let mut ua_hashes = Vec::with_capacity(unsigned_attrs_der.len());
    for u in unsigned_attrs_der {
        ua_hashes.push(OctetString::new(streebog_256(u).to_vec()).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("ATSHashIndex attr hash error: {e}"))
        })?);
    }

    let ats = AtsHashIndexV3Der {
        hash_ind_algorithm: AlgorithmIdentifierOwned {
            oid: parse_oid(OID_STREEBOG_256)?,
            parameters: None,
        },
        certificates_hash_index: cert_hashes,
        crls_hash_index: crl_hashes,
        unsigned_attrs_hash_index: ua_hashes,
    };
    let ats_der = ats.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("ATSHashIndexV3 DER encode error: {e}"))
    })?;

    let mut combined = Vec::with_capacity(32 + ats_der.len());
    combined.extend_from_slice(&streebog_256(content_bytes));
    combined.extend_from_slice(&ats_der);
    let imprint = streebog_256(&combined);
    Ok((ats_der, imprint))
}

/// Verifies a client detached `CAdES-BES` signature over untouched raw `content_bytes`, checks
/// RFC 3161 TSP `messageImprint` & OCSP `CertStatus::Good` at `T_sig`, and packs the archival
/// `CAdES-X Long Type 1` (`1`) or `CAdES-A` (`2`) DER container.
pub fn enhance_cades(
    content_bytes: &[u8],
    cades_bes_der: &[u8],
    evidence: &TspOcspEvidenceBundle,
    target_profile: CadesTargetProfile,
) -> Result<EnhancedCadesResult, CryptoGostError> {
    if evidence.chain_certs_der_hex.len() > 8 {
        return Err(CryptoGostError::CadesTspOcspInvalid(
            "AIA certificate chain exceeds maximum of 8 links (ADR-035)".to_owned(),
        ));
    }

    // Step 1: Verify client CAdES-BES mathematically over exact untouched raw content bytes.
    let verified = verify_cades_bes_detached(content_bytes, cades_bes_der)?;

    // Step 2: Decode and verify RFC 3161 `signature-time-stamp` token.
    let sig_tsp_der = hex::decode(&evidence.signature_tsp_der_hex).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid signature_tsp_der_hex: {e}"))
    })?;
    let sig_tst = Rfc3161TstInfo::from_der(&sig_tsp_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid RFC 3161 signature TSTInfo DER: {e}"))
    })?;

    let expected_sig_imprint: Vec<u8> = match sig_tst
        .message_imprint
        .hash_algorithm
        .oid
        .to_string()
        .as_str()
    {
        OID_STREEBOG_256 => streebog_256(&verified.signature_value).to_vec(),
        OID_STREEBOG_512 => streebog_512(&verified.signature_value).to_vec(),
        other => {
            return Err(CryptoGostError::CadesTspOcspInvalid(format!(
                "TSP messageImprint uses non-Streebog OID '{other}'"
            )));
        }
    };
    if !bool::from(
        sig_tst
            .message_imprint
            .hashed_message
            .as_bytes()
            .ct_eq(&expected_sig_imprint),
    ) {
        return Err(CryptoGostError::CadesTspOcspInvalid(
            "RFC 3161 TSP messageImprint does not match Streebog(signatureValue)".to_owned(),
        ));
    }
    let t_sig_unix = sig_tst.gen_time.to_unix_duration().as_secs();

    // Ensure signer certificate was valid at trusted T_sig.
    if t_sig_unix < verified.signer_identity.not_before_unix
        || t_sig_unix > verified.signer_identity.not_after_unix
    {
        return Err(CryptoGostError::CadesTspOcspInvalid(format!(
            "signer certificate not valid at trusted T_sig={t_sig_unix} (valid {}..={})",
            verified.signer_identity.not_before_unix, verified.signer_identity.not_after_unix
        )));
    }

    // Step 3: Decode and verify OCSP response (`CertStatus::Good` covering `T_sig`).
    let ocsp_der = hex::decode(&evidence.ocsp_response_der_hex).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid ocsp_response_der_hex: {e}"))
    })?;
    let ocsp = OcspEvidenceDer::from_der(&ocsp_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid OCSP response DER: {e}"))
    })?;

    let expected_cert_hash = streebog_256(&verified.signer_cert_der);
    if !bool::from(ocsp.cert_hash.as_bytes().ct_eq(&expected_cert_hash)) {
        return Err(CryptoGostError::CadesTspOcspInvalid(
            "OCSP response certHash does not match signer certificate".to_owned(),
        ));
    }
    let status_byte = ocsp.status_code.as_bytes().last().copied().unwrap_or(2);
    let ocsp_status = match status_byte {
        0 => OcspCertStatus::Good,
        1 => OcspCertStatus::Revoked,
        _ => OcspCertStatus::Unknown,
    };
    if ocsp_status != OcspCertStatus::Good {
        return Err(CryptoGostError::CadesTspOcspInvalid(format!(
            "OCSP certificate status at T_sig is {ocsp_status:?} (expected Good)"
        )));
    }
    let this_upd = ocsp.this_update.to_unix_duration().as_secs();
    let next_upd = ocsp.next_update.to_unix_duration().as_secs();
    if t_sig_unix < this_upd || t_sig_unix > next_upd {
        return Err(CryptoGostError::CadesTspOcspInvalid(format!(
            "OCSP validity window [{this_upd}, {next_upd}] does not cover T_sig={t_sig_unix}"
        )));
    }

    // Step 4: Collect certificate values & refs (signer + AIA chain).
    let mut all_certs_der = vec![verified.signer_cert_der.clone()];
    for hex_cert in &evidence.chain_certs_der_hex {
        let cert_bytes = hex::decode(hex_cert).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("invalid chain cert hex: {e}"))
        })?;
        // Validate each chain cert is well-formed X.509 DER.
        let _ = x509_cert::Certificate::from_der(&cert_bytes).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("malformed chain X.509 DER: {e}"))
        })?;
        all_certs_der.push(cert_bytes);
    }

    let cert_refs_bytes = build_hash_list_octets(&all_certs_der);
    let rev_refs_bytes = streebog_256(&ocsp_der).to_vec();
    let cert_values_bytes = concat_length_prefixed(&all_certs_der);

    // Step 5: Verify `id-aa-ets-escTimeStamp` (`.25`) — mandatory, no silent downgrade to CAdES-T!
    let esc_tsp_der = hex::decode(&evidence.esc_tsp_der_hex).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid esc_tsp_der_hex: {e}"))
    })?;
    let esc_tst = Rfc3161TstInfo::from_der(&esc_tsp_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid ESC TSTInfo DER: {e}"))
    })?;
    let esc_imprint = compute_esc_timestamp_imprint(
        &verified.signature_value,
        &sig_tsp_der,
        &cert_refs_bytes,
        &rev_refs_bytes,
    );
    if !bool::from(
        esc_tst
            .message_imprint
            .hashed_message
            .as_bytes()
            .ct_eq(&esc_imprint),
    ) {
        return Err(CryptoGostError::CadesTspOcspInvalid(
            "ESC timestamp messageImprint does not match (signature || sigTS || certRefs || revRefs)"
                .to_owned(),
        ));
    }
    let esc_time_unix = esc_tst.gen_time.to_unix_duration().as_secs();
    if esc_time_unix < t_sig_unix {
        return Err(CryptoGostError::CadesTspOcspInvalid(
            "ESC timestamp genTime precedes signature-time-stamp genTime".to_owned(),
        ));
    }

    // Pack unsigned attributes `.14`, `.21`, `.22`, `.23`, `.24`, `.25` into SignerInfo.
    let mut unsigned_list = vec![
        make_octet_attr(OID_SIGNATURE_TIMESTAMP_TOKEN, &sig_tsp_der)?,
        make_octet_attr(OID_COMPLETE_CERT_REFS, &cert_refs_bytes)?,
        make_octet_attr(OID_COMPLETE_REVOCATION_REFS, &rev_refs_bytes)?,
        make_octet_attr(OID_CERT_VALUES, &cert_values_bytes)?,
        make_octet_attr(OID_REVOCATION_VALUES, &ocsp_der)?,
        make_octet_attr(OID_ESC_TIMESTAMP, &esc_tsp_der)?,
    ];

    let mut archive_ts_unix = None;
    let mut ats_hash_index_v3_hex = None;

    if target_profile == CadesTargetProfile::CadesAArchiveV3 {
        let arch_hex = evidence.archive_tsp_der_hex.as_ref().ok_or_else(|| {
            CryptoGostError::CadesTspOcspInvalid(
                "CadesAArchiveV3 requires archive_tsp_der_hex".to_owned(),
            )
        })?;
        let arch_tsp_der = hex::decode(arch_hex).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("invalid archive_tsp_der_hex: {e}"))
        })?;
        let arch_tst = Rfc3161TstInfo::from_der(&arch_tsp_der).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("invalid archive TSTInfo DER: {e}"))
        })?;

        let prev_attrs_der: Vec<Vec<u8>> = unsigned_list
            .iter()
            .map(|a| {
                a.to_der().map_err(|e| {
                    CryptoGostError::CadesTspOcspInvalid(format!("attr DER encode error: {e}"))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let (ats_der, expected_arch_imprint) = compute_ats_hash_index_v3_imprint(
            content_bytes,
            &all_certs_der,
            &ocsp_der,
            &prev_attrs_der,
        )?;

        if !bool::from(
            arch_tst
                .message_imprint
                .hashed_message
                .as_bytes()
                .ct_eq(&expected_arch_imprint),
        ) {
            return Err(CryptoGostError::CadesTspOcspInvalid(
                "CAdES-A archive-time-stamp-v3 messageImprint does not match ATSHashIndexV3"
                    .to_owned(),
            ));
        }

        let arch_gen_unix = arch_tst.gen_time.to_unix_duration().as_secs();
        if arch_gen_unix <= esc_time_unix {
            return Err(CryptoGostError::CadesTspOcspInvalid(
                "CAdES-A archive timestamp genTime must strictly increase beyond previous timestamp"
                    .to_owned(),
            ));
        }

        unsigned_list.push(make_octet_attr(OID_ATS_HASH_INDEX_V3, &ats_der)?);
        unsigned_list.push(make_octet_attr(OID_ARCHIVE_TIMESTAMP_V3, &arch_tsp_der)?);
        archive_ts_unix = Some(arch_gen_unix);
        ats_hash_index_v3_hex = Some(hex::encode(expected_arch_imprint));
    }

    let unsigned_attr_count = unsigned_list.len();
    let mut unsigned_set = SetOfVec::new();
    for attr in unsigned_list {
        unsigned_set.insert(attr).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("unsignedAttrs insert error: {e}"))
        })?;
    }

    // Clone SignedData, attach unsigned_attrs to the verified SignerInfo, and re-encode DER.
    let mut signed_data = verified.signed_data;
    let mut updated_signers = SetOfVec::new();
    let mut first_updated = false;
    for si in signed_data.signer_infos.0.into_vec() {
        let mut si_mut = si;
        if !first_updated {
            si_mut.unsigned_attrs = Some(unsigned_set.clone());
            first_updated = true;
        }
        updated_signers.insert(si_mut).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("SignerInfo re-insert error: {e}"))
        })?;
    }
    signed_data.signer_infos = cms::signed_data::SignerInfos(updated_signers);

    let sd_der = signed_data.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("enhanced SignedData DER encode error: {e}"))
    })?;
    let content_info = ContentInfo {
        content_type: parse_oid(OID_ID_SIGNED_DATA)?,
        content: Any::from_der(&sd_der).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("enhanced SignedData Any error: {e}"))
        })?,
    };
    let enhanced_cades_der = content_info.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("enhanced ContentInfo DER encode error: {e}"))
    })?;

    Ok(EnhancedCadesResult {
        enhanced_cades_der,
        audit: CadesEnhancementAudit {
            profile: target_profile,
            t_sig_unix,
            archive_ts_unix,
            ocsp_status,
            content_digest_hex: verified.content_digest_hex,
            signature_imprint_hex: hex::encode(&expected_sig_imprint),
            ats_hash_index_v3_hex,
            unsigned_attr_count,
            chain_cert_count: all_certs_der.len(),
        },
    })
}

fn make_octet_attr(oid_str: &str, payload: &[u8]) -> Result<Attribute, CryptoGostError> {
    let oct = OctetString::new(payload.to_vec()).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("attr OctetString error: {e}"))
    })?;
    let oct_der = oct.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("attr OctetString DER error: {e}"))
    })?;
    let any = Any::from_der(&oct_der)
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("attr Any error: {e}")))?;
    let mut values = SetOfVec::new();
    values
        .insert(any)
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("attr set insert error: {e}")))?;
    Ok(Attribute {
        oid: parse_oid(oid_str)?,
        values,
    })
}

fn build_hash_list_octets(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(items.len() * 32);
    for item in items {
        out.extend_from_slice(&streebog_256(item));
    }
    out
}

fn concat_length_prefixed(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for item in items {
        let len = u32::try_from(item.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(item);
    }
    out
}
