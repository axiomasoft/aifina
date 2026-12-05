//! Server-side `Split CAdES Enhancement` (`ADR-035`): verifies client detached `CAdES-BES`
//! signatures and enhances them with cryptographically verified RFC 3161 TSP (`TimeStampToken`) +
//! RFC 6960 OCSP (`OCSPResponse`/`BasicOCSPResponse`) proofs into archival `CAdES-X Long Type 1`
//! (`profile == 1`) and `CAdES-A` (`ATSHashIndexV3` Streebog-256, `profile == 2`) DER containers.
//!
//! Zero network I/O: trusted roots, TSP tokens, OCSP proofs, and AIA chain certificates are passed
//! in via `TspOcspEvidenceBundle`. Unsigned bare `TSTInfo` or unsigned OCSP payloads are rejected
//! with status `41`. Archival restamping preserves all prior unsigned attributes and enforces
//! strictly increasing timestamp chronology across every renewal.

use std::time::Duration;

use cms::cert::CertificateChoices;
use cms::content_info::{CmsVersion, ContentInfo};
use cms::signed_data::{
    CertificateSet, EncapsulatedContentInfo, SignedData, SignerIdentifier, SignerInfo, SignerInfos,
};
use der::asn1::{BitString, GeneralizedTime, ObjectIdentifier, OctetString, SetOfVec, Uint};
use der::{
    Any, Decode, Encode, Reader as DerReader, Sequence, SliceReader, Tag, TagMode, TagNumber,
    Tagged,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as Sha2Digest, Sha256};
use subtle::ConstantTimeEq;
use x509_cert::Certificate;
use x509_cert::attr::Attribute;
use x509_cert::spki::AlgorithmIdentifierOwned;

use crate::CryptoGostError;
use crate::gost_verify::{
    GostKeyPair, OID_CONTENT_TYPE, OID_EKU_OCSP_SIGNING, OID_EKU_TIME_STAMPING,
    OID_GOST3410_2012_256, OID_GOST3410_2012_256_SIG, OID_GOST3410_2012_512,
    OID_GOST3410_2012_512_SIG, OID_ID_SIGNED_DATA, OID_MESSAGE_DIGEST, OID_STREEBOG_256,
    OID_STREEBOG_512, cert_has_eku, extract_gost_public_key, find_signer_certificate, parse_oid,
    streebog_256, streebog_512, verify_cades_bes_detached, verify_cert_chain_gost,
    verify_cert_chain_gost_with_issuer, verify_gost_digest_signature,
};

// ============================================================================
// CAdES-X Long Type 1, CAdES-A, RFC 3161 & RFC 6960 OIDs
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
/// RFC 3161 `id-ct-TSTInfo`: `1.2.840.113549.1.9.16.1.4`.
pub const OID_ID_CT_TST_INFO: &str = "1.2.840.113549.1.9.16.1.4";
/// RFC 3161 default TSA policy OID used in offline tokens: `1.2.643.7.1.0.2`.
pub const OID_DEFAULT_TSA_POLICY: &str = "1.2.643.7.1.0.2";
/// RFC 6960 `id-pkix-ocsp-basic`: `1.3.6.1.5.5.7.48.1.1`.
pub const OID_OCSP_BASIC: &str = "1.3.6.1.5.5.7.48.1.1";
/// SHA-256 OID (permitted in RFC 6960 `CertID.hashAlgorithm`): `2.16.840.1.101.3.4.2.1`.
const OID_SHA256: &str = "2.16.840.1.101.3.4.2.1";
/// SHA-1 OID (standard RFC 6960 §4.2.1 key/issuer identifier hash): `1.3.14.3.2.26`.
const OID_SHA1: &str = "1.3.14.3.2.26";

/// Pure-Rust FIPS 180-4 SHA-1 digest used ONLY for RFC 6960 OCSP `ResponderID.byKey` (20-byte
/// `KeyHash`) and `CertID` key/issuer lookup — NEVER for signature verification.
pub(crate) fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in padded.as_chunks::<64>().0 {
        for (i, slot) in w.iter_mut().enumerate().take(16) {
            let off = i * 4;
            *slot =
                u32::from_be_bytes([chunk[off], chunk[off + 1], chunk[off + 2], chunk[off + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC_u32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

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

/// OCSP certificate revocation status (RFC 6960 §4.2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OcspCertStatus {
    /// Certificate valid at `T_sig` (`[0] IMPLICIT NULL`).
    Good = 0,
    /// Certificate revoked (`[1] IMPLICIT RevokedInfo`).
    Revoked = 1,
    /// Responder has no knowledge of certificate (`[2] IMPLICIT UnknownInfo`).
    Unknown = 2,
}

/// RFC 3161 `MessageImprint` ASN.1 DER structure.
#[derive(Clone, Debug, PartialEq, Eq, Sequence)]
struct Rfc3161MessageImprint {
    hash_algorithm: AlgorithmIdentifierOwned,
    hashed_message: OctetString,
}

/// RFC 3161 `TSTInfo` ASN.1 DER structure (mandatory prefix; optional trailing fields parsed cleanly).
#[derive(Clone, Debug, PartialEq, Eq, Sequence)]
struct Rfc3161TstInfo {
    version: Uint,
    policy: ObjectIdentifier,
    message_imprint: Rfc3161MessageImprint,
    serial_number: Uint,
    gen_time: GeneralizedTime,
}

/// ETSI EN 319 122-1 `ATSHashIndexV3` ASN.1 DER structure.
#[derive(Clone, Debug, PartialEq, Eq, Sequence)]
struct AtsHashIndexV3Der {
    hash_ind_algorithm: AlgorithmIdentifierOwned,
    certificates_hash_index: Vec<OctetString>,
    crls_hash_index: Vec<OctetString>,
    unsigned_attrs_hash_index: Vec<OctetString>,
}

/// RFC 6960 `CertID` ASN.1 DER structure.
#[derive(Clone, Debug, PartialEq, Eq, Sequence)]
struct OcspCertId {
    hash_algorithm: AlgorithmIdentifierOwned,
    issuer_name_hash: OctetString,
    issuer_key_hash: OctetString,
    serial_number: x509_cert::serial_number::SerialNumber,
}

/// RFC 6960 `ResponseBytes` ASN.1 DER structure.
#[derive(Clone, Debug, PartialEq, Eq, Sequence)]
struct OcspResponseBytes {
    response_type: ObjectIdentifier,
    response: OctetString,
}

/// Externally fetched TSP/OCSP/AIA bundle supplied as hex-encoded DER slices (`0` network I/O).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TspOcspEvidenceBundle {
    /// Hex-encoded signed RFC 3161 `TimeStampToken` (CMS `ContentInfo` `SignedData` encapsulating
    /// `id-ct-TSTInfo`) for `signature-time-stamp` (`messageImprint == Streebog(signatureValue)`).
    /// May be empty only when restamping an already enhanced `CAdES-X Long Type 1` / `CAdES-A` container.
    #[serde(default)]
    pub signature_tsp_der_hex: String,
    /// Hex-encoded signed RFC 6960 `OCSPResponse` (`BasicOCSPResponse` with `CertStatus::Good` at `T_sig`).
    /// May be empty only when restamping an already enhanced `CAdES-X Long Type 1` / `CAdES-A` container.
    #[serde(default)]
    pub ocsp_response_der_hex: String,
    /// Hex-encoded AIA intermediate/auxiliary certificate DERs (max 8 links per `ADR-035`).
    #[serde(default)]
    pub chain_certs_der_hex: Vec<String>,
    /// Hex-encoded trusted Mintcifry/FNS root CA certificate DERs used to anchor the signer, TSA,
    /// and OCSP responder chains. Mandatory (empty list fails closed with status `41`).
    #[serde(default)]
    pub trusted_roots_der_hex: Vec<String>,
    /// Hex-encoded signed RFC 3161 `TimeStampToken` for `id-aa-ets-escTimeStamp` (`.25`).
    /// May be empty only when restamping an already enhanced `CAdES-X Long Type 1` / `CAdES-A` container.
    #[serde(default)]
    pub esc_tsp_der_hex: String,
    /// Optional hex-encoded signed RFC 3161 `TimeStampToken` for `archive-time-stamp-v3` (required for `CadesAArchiveV3`).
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
    /// Latest archive timestamp `genTime` when `CadesAArchiveV3` was produced.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_ts_unix: Option<u64>,
    /// Total count of `archive-time-stamp-v3` tokens preserved in the container.
    pub archive_ts_count: usize,
    /// OCSP certificate status verified at `T_sig`.
    pub ocsp_status: OcspCertStatus,
    /// Lowercase hex Streebog digest of the untouched raw document bytes.
    pub content_digest_hex: String,
    /// Lowercase hex Streebog digest of the enhanced signature value.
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

// ============================================================================
// Standards-Compliant RFC 3161 TimeStampToken & RFC 6960 OCSPResponse Builders
// ============================================================================

/// Builds a standards-compliant RFC 3161 `TSTInfo` DER payload (for embedding inside a signed
/// RFC 3161 `TimeStampToken`). Note: bare unsigned `TSTInfo` is rejected by `enhance_cades`;
/// use `build_rfc3161_timestamp_token_der` to produce a signed `TimeStampToken`.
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

/// Builds a standards-compliant signed RFC 3161 §2.4.2 `TimeStampToken` (CMS `ContentInfo`
/// containing `SignedData` with `eContentType = id-ct-TSTInfo` signed by `tsa_keypair`).
pub fn build_rfc3161_timestamp_token_der(
    hashed_message: &[u8],
    serial: u64,
    gen_time_unix: u64,
    tsa_cert_der: &[u8],
    tsa_keypair: &GostKeyPair,
    extra_certs_der: &[Vec<u8>],
) -> Result<Vec<u8>, CryptoGostError> {
    let tst_info_der = build_rfc3161_tst_info_der(hashed_message, serial, gen_time_unix)?;
    let tsa_cert = Certificate::from_der(tsa_cert_der)
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("invalid TSA cert DER: {e}")))?;
    let curve = tsa_keypair.public.curve;
    let is_512 = curve.coord_bytes() == 64;

    let tst_digest: Vec<u8> = if is_512 {
        streebog_512(&tst_info_der).to_vec()
    } else {
        streebog_256(&tst_info_der).to_vec()
    };

    let digest_alg = AlgorithmIdentifierOwned {
        oid: parse_oid(curve.digest_oid())?,
        parameters: None,
    };

    let id_ct_tst_oid = parse_oid(OID_ID_CT_TST_INFO)?;

    // Signed attribute 1: contentType = id-ct-TSTInfo
    let ct_any = Any::from_der(&id_ct_tst_oid.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("id-ct-TSTInfo DER error: {e}"))
    })?)
    .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("id-ct-TSTInfo Any error: {e}")))?;
    let mut ct_set = SetOfVec::new();
    ct_set
        .insert(ct_any)
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("ct set error: {e}")))?;
    let ct_attr = Attribute {
        oid: parse_oid(OID_CONTENT_TYPE)?,
        values: ct_set,
    };

    // Signed attribute 2: messageDigest = Streebog(TSTInfo)
    let md_oct = OctetString::new(tst_digest)
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("md oct error: {e}")))?;
    let md_any = Any::from_der(
        &md_oct
            .to_der()
            .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("md oct DER error: {e}")))?,
    )
    .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("md Any error: {e}")))?;
    let mut md_set = SetOfVec::new();
    md_set
        .insert(md_any)
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("md set error: {e}")))?;
    let md_attr = Attribute {
        oid: parse_oid(OID_MESSAGE_DIGEST)?,
        values: md_set,
    };

    let mut signed_attrs = SetOfVec::new();
    for attr in [ct_attr, md_attr] {
        signed_attrs.insert(attr).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("TSA signedAttrs insert error: {e}"))
        })?;
    }

    let signed_attrs_der = signed_attrs.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("TSA signedAttrs DER encode error: {e}"))
    })?;
    let attrs_digest: Vec<u8> = if is_512 {
        streebog_512(&signed_attrs_der).to_vec()
    } else {
        streebog_256(&signed_attrs_der).to_vec()
    };
    let sig_bytes = tsa_keypair.sign_digest_deterministic(&attrs_digest)?;

    let sid = SignerIdentifier::IssuerAndSerialNumber(cms::cert::IssuerAndSerialNumber {
        issuer: tsa_cert.tbs_certificate.issuer.clone(),
        serial_number: tsa_cert.tbs_certificate.serial_number.clone(),
    });

    let signer_info = SignerInfo {
        version: CmsVersion::V1,
        sid,
        digest_alg: digest_alg.clone(),
        signed_attrs: Some(signed_attrs),
        signature_algorithm: AlgorithmIdentifierOwned {
            oid: parse_oid(curve.signature_alg_oid())?,
            parameters: None,
        },
        signature: OctetString::new(sig_bytes)
            .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("TSA sig oct error: {e}")))?,
        unsigned_attrs: None,
    };

    let mut digest_algs = SetOfVec::new();
    digest_algs.insert(digest_alg).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("TSA digest_algs insert error: {e}"))
    })?;

    let mut cert_choices = vec![CertificateChoices::Certificate(tsa_cert)];
    for extra_der in extra_certs_der {
        let extra = Certificate::from_der(extra_der).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("invalid TSA chain cert DER: {e}"))
        })?;
        cert_choices.push(CertificateChoices::Certificate(extra));
    }
    let cert_set = CertificateSet(SetOfVec::try_from(cert_choices).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("TSA CertificateSet error: {e}"))
    })?);

    let mut signer_infos_set = SetOfVec::new();
    signer_infos_set.insert(signer_info).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("TSA SignerInfos insert error: {e}"))
    })?;

    let tst_oct = OctetString::new(tst_info_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("TSTInfo OctetString error: {e}"))
    })?;
    let tst_econtent = Any::from_der(&tst_oct.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("TSTInfo OctetString DER error: {e}"))
    })?)
    .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("TSTInfo Any error: {e}")))?;

    let signed_data = SignedData {
        version: CmsVersion::V3,
        digest_algorithms: digest_algs,
        encap_content_info: EncapsulatedContentInfo {
            econtent_type: id_ct_tst_oid,
            econtent: Some(tst_econtent),
        },
        certificates: Some(cert_set),
        crls: None,
        signer_infos: SignerInfos(signer_infos_set),
    };

    let sd_der = signed_data.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("TSA SignedData DER encode error: {e}"))
    })?;
    let content_info = ContentInfo {
        content_type: parse_oid(OID_ID_SIGNED_DATA)?,
        content: Any::from_der(&sd_der).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("TSA SignedData Any error: {e}"))
        })?,
    };
    content_info.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("TimeStampToken DER encode error: {e}"))
    })
}

/// Builds a standards-compliant signed RFC 6960 §4.2.1 `OCSPResponse` (`BasicOCSPResponse`)
/// signed by `responder_keypair` covering `signer_cert_der` issued by `issuer_cert_der`.
#[allow(clippy::too_many_arguments)]
pub fn build_rfc6960_ocsp_response_der(
    signer_cert_der: &[u8],
    issuer_cert_der: &[u8],
    status: OcspCertStatus,
    produced_at_unix: u64,
    this_update_unix: u64,
    next_update_unix: u64,
    responder_cert_der: &[u8],
    responder_keypair: &GostKeyPair,
) -> Result<Vec<u8>, CryptoGostError> {
    let signer_cert = Certificate::from_der(signer_cert_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid signer cert DER for OCSP: {e}"))
    })?;
    let issuer_cert = Certificate::from_der(issuer_cert_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid issuer cert DER for OCSP: {e}"))
    })?;
    let responder_cert = Certificate::from_der(responder_cert_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid OCSP responder cert DER: {e}"))
    })?;

    let issuer_name_der = signer_cert.tbs_certificate.issuer.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("OCSP issuer name DER error: {e}"))
    })?;
    let issuer_key_bytes = issuer_cert
        .tbs_certificate
        .subject_public_key_info
        .subject_public_key
        .raw_bytes();

    let cert_id = OcspCertId {
        hash_algorithm: AlgorithmIdentifierOwned {
            oid: parse_oid(OID_STREEBOG_256)?,
            parameters: None,
        },
        issuer_name_hash: OctetString::new(streebog_256(&issuer_name_der).to_vec()).map_err(
            |e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP issuerNameHash error: {e}")),
        )?,
        issuer_key_hash: OctetString::new(streebog_256(issuer_key_bytes).to_vec()).map_err(
            |e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP issuerKeyHash error: {e}")),
        )?,
        serial_number: signer_cert.tbs_certificate.serial_number.clone(),
    };
    let cert_id_der = cert_id
        .to_der()
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP CertID DER error: {e}")))?;

    // CertStatus: good [0] IMPLICIT NULL (0x80 0x00), revoked [1] IMPLICIT RevokedInfo (0xA1 ...),
    // unknown [2] IMPLICIT NULL (0x82 0x00).
    let cert_status_der: Vec<u8> = match status {
        OcspCertStatus::Good => vec![0x80, 0x00],
        OcspCertStatus::Revoked => {
            let rev_time =
                GeneralizedTime::from_unix_duration(Duration::from_secs(this_update_unix))
                    .map_err(|e| {
                        CryptoGostError::CadesTspOcspInvalid(format!(
                            "OCSP revocationTime error: {e}"
                        ))
                    })?
                    .to_der()
                    .map_err(|e| {
                        CryptoGostError::CadesTspOcspInvalid(format!(
                            "OCSP revocationTime DER: {e}"
                        ))
                    })?;
            encode_tlv(0xA1, &rev_time)
        }
        OcspCertStatus::Unknown => vec![0x82, 0x00],
    };

    let this_upd_der = GeneralizedTime::from_unix_duration(Duration::from_secs(this_update_unix))
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP thisUpdate error: {e}")))?
        .to_der()
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP thisUpdate DER: {e}")))?;

    let next_upd_inner = GeneralizedTime::from_unix_duration(Duration::from_secs(next_update_unix))
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP nextUpdate error: {e}")))?
        .to_der()
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP nextUpdate DER: {e}")))?;
    // nextUpdate [0] EXPLICIT GeneralizedTime
    let next_upd_der = encode_tlv(0xA0, &next_upd_inner);

    let mut single_resp_body = Vec::new();
    single_resp_body.extend_from_slice(&cert_id_der);
    single_resp_body.extend_from_slice(&cert_status_der);
    single_resp_body.extend_from_slice(&this_upd_der);
    single_resp_body.extend_from_slice(&next_upd_der);
    let single_resp_der = encode_tlv(0x30, &single_resp_body);
    let responses_seq_der = encode_tlv(0x30, &single_resp_der);

    // responderID: byName [1] EXPLICIT Name
    let responder_name_der = responder_cert
        .tbs_certificate
        .subject
        .to_der()
        .map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("OCSP responder Name DER: {e}"))
        })?;
    let responder_id_der = encode_tlv(0xA1, &responder_name_der);

    let produced_at_der =
        GeneralizedTime::from_unix_duration(Duration::from_secs(produced_at_unix))
            .map_err(|e| {
                CryptoGostError::CadesTspOcspInvalid(format!("OCSP producedAt error: {e}"))
            })?
            .to_der()
            .map_err(|e| {
                CryptoGostError::CadesTspOcspInvalid(format!("OCSP producedAt DER: {e}"))
            })?;

    let mut tbs_body = Vec::new();
    tbs_body.extend_from_slice(&responder_id_der);
    tbs_body.extend_from_slice(&produced_at_der);
    tbs_body.extend_from_slice(&responses_seq_der);
    let tbs_response_data_der = encode_tlv(0x30, &tbs_body);

    let curve = responder_keypair.public.curve;
    let tbs_digest: Vec<u8> = if curve.coord_bytes() == 64 {
        streebog_512(&tbs_response_data_der).to_vec()
    } else {
        streebog_256(&tbs_response_data_der).to_vec()
    };
    let sig_bytes = responder_keypair.sign_digest_deterministic(&tbs_digest)?;

    let sig_alg_der = AlgorithmIdentifierOwned {
        oid: parse_oid(curve.signature_alg_oid())?,
        parameters: None,
    }
    .to_der()
    .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP sigAlg DER: {e}")))?;

    let sig_bs_der = BitString::from_bytes(&sig_bytes)
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP sig BitString: {e}")))?
        .to_der()
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP sig DER: {e}")))?;

    // certs [0] EXPLICIT SEQUENCE OF Certificate
    let certs_seq_der = encode_tlv(0x30, responder_cert_der);
    let certs_tagged_der = encode_tlv(0xA0, &certs_seq_der);

    let mut basic_body = Vec::new();
    basic_body.extend_from_slice(&tbs_response_data_der);
    basic_body.extend_from_slice(&sig_alg_der);
    basic_body.extend_from_slice(&sig_bs_der);
    basic_body.extend_from_slice(&certs_tagged_der);
    let basic_ocsp_der = encode_tlv(0x30, &basic_body);

    let resp_bytes = OcspResponseBytes {
        response_type: parse_oid(OID_OCSP_BASIC)?,
        response: OctetString::new(basic_ocsp_der).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("OCSP responseBytes oct error: {e}"))
        })?,
    };
    let resp_bytes_der = resp_bytes.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("OCSP responseBytes DER: {e}"))
    })?;
    let resp_bytes_tagged = encode_tlv(0xA0, &resp_bytes_der);

    // OCSPResponseStatus ::= ENUMERATED { successful(0) } -> 0x0A 0x01 0x00
    let mut ocsp_resp_body = vec![0x0A, 0x01, 0x00];
    ocsp_resp_body.extend_from_slice(&resp_bytes_tagged);
    Ok(encode_tlv(0x30, &ocsp_resp_body))
}

/// Builds a standards-compliant signed RFC 6960 `OCSPResponse` whose `ResponderID` uses
/// `byKey [2] KeyHash` with the standard 20-byte RFC 6960 §4.2.1 SHA-1 hash of the responder's
/// `subjectPublicKey` bit-string content (while signing the response with GOST R 34.10-2012).
#[allow(clippy::too_many_arguments)]
pub fn build_rfc6960_ocsp_response_by_key_sha1_der(
    signer_cert_der: &[u8],
    issuer_cert_der: &[u8],
    responder_cert_der: &[u8],
    responder_keypair: &GostKeyPair,
    status: OcspCertStatus,
    this_update_unix: u64,
    next_update_unix: u64,
    produced_at_unix: u64,
) -> Result<Vec<u8>, CryptoGostError> {
    let signer_cert = Certificate::from_der(signer_cert_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid signer cert DER for OCSP: {e}"))
    })?;
    let issuer_cert = Certificate::from_der(issuer_cert_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid issuer cert DER for OCSP: {e}"))
    })?;
    let responder_cert = Certificate::from_der(responder_cert_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid OCSP responder cert DER: {e}"))
    })?;

    let issuer_name_der = signer_cert.tbs_certificate.issuer.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("OCSP issuer name DER error: {e}"))
    })?;
    let issuer_key_bytes = issuer_cert
        .tbs_certificate
        .subject_public_key_info
        .subject_public_key
        .raw_bytes();

    let cert_id = OcspCertId {
        hash_algorithm: AlgorithmIdentifierOwned {
            oid: parse_oid(OID_SHA1)?,
            parameters: None,
        },
        issuer_name_hash: OctetString::new(sha1_digest(&issuer_name_der).to_vec()).map_err(
            |e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP issuerNameHash error: {e}")),
        )?,
        issuer_key_hash: OctetString::new(sha1_digest(issuer_key_bytes).to_vec()).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("OCSP issuerKeyHash error: {e}"))
        })?,
        serial_number: signer_cert.tbs_certificate.serial_number.clone(),
    };
    let cert_id_der = cert_id
        .to_der()
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP CertID DER error: {e}")))?;

    let cert_status_der: Vec<u8> = match status {
        OcspCertStatus::Good => vec![0x80, 0x00],
        OcspCertStatus::Revoked => {
            let rev_time =
                GeneralizedTime::from_unix_duration(Duration::from_secs(this_update_unix))
                    .map_err(|e| {
                        CryptoGostError::CadesTspOcspInvalid(format!(
                            "OCSP revocationTime error: {e}"
                        ))
                    })?
                    .to_der()
                    .map_err(|e| {
                        CryptoGostError::CadesTspOcspInvalid(format!(
                            "OCSP revocationTime DER: {e}"
                        ))
                    })?;
            encode_tlv(0xA1, &rev_time)
        }
        OcspCertStatus::Unknown => vec![0x82, 0x00],
    };

    let this_upd_der = GeneralizedTime::from_unix_duration(Duration::from_secs(this_update_unix))
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP thisUpdate error: {e}")))?
        .to_der()
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP thisUpdate DER: {e}")))?;

    let next_upd_inner = GeneralizedTime::from_unix_duration(Duration::from_secs(next_update_unix))
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP nextUpdate error: {e}")))?
        .to_der()
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP nextUpdate DER: {e}")))?;
    let next_upd_der = encode_tlv(0xA0, &next_upd_inner);

    let mut single_resp_body = Vec::new();
    single_resp_body.extend_from_slice(&cert_id_der);
    single_resp_body.extend_from_slice(&cert_status_der);
    single_resp_body.extend_from_slice(&this_upd_der);
    single_resp_body.extend_from_slice(&next_upd_der);
    let single_resp_der = encode_tlv(0x30, &single_resp_body);
    let responses_seq_der = encode_tlv(0x30, &single_resp_der);

    // responderID: byKey [2] EXPLICIT OCTET STRING (20-byte SHA-1 of responder SPKI raw bytes)
    let responder_raw_pk = responder_cert
        .tbs_certificate
        .subject_public_key_info
        .subject_public_key
        .raw_bytes();
    let key_hash_oct = OctetString::new(sha1_digest(responder_raw_pk).to_vec())
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP KeyHash oct: {e}")))?
        .to_der()
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP KeyHash DER: {e}")))?;
    let responder_id_der = encode_tlv(0xA2, &key_hash_oct);

    let produced_at_der =
        GeneralizedTime::from_unix_duration(Duration::from_secs(produced_at_unix))
            .map_err(|e| {
                CryptoGostError::CadesTspOcspInvalid(format!("OCSP producedAt error: {e}"))
            })?
            .to_der()
            .map_err(|e| {
                CryptoGostError::CadesTspOcspInvalid(format!("OCSP producedAt DER: {e}"))
            })?;

    let mut tbs_body = Vec::new();
    tbs_body.extend_from_slice(&responder_id_der);
    tbs_body.extend_from_slice(&produced_at_der);
    tbs_body.extend_from_slice(&responses_seq_der);
    let tbs_response_data_der = encode_tlv(0x30, &tbs_body);

    let curve = responder_keypair.public.curve;
    let tbs_digest: Vec<u8> = if curve.coord_bytes() == 64 {
        streebog_512(&tbs_response_data_der).to_vec()
    } else {
        streebog_256(&tbs_response_data_der).to_vec()
    };
    let sig_bytes = responder_keypair.sign_digest_deterministic(&tbs_digest)?;

    let sig_alg_der = AlgorithmIdentifierOwned {
        oid: parse_oid(curve.signature_alg_oid())?,
        parameters: None,
    }
    .to_der()
    .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP sigAlg DER: {e}")))?;

    let sig_bs_der = BitString::from_bytes(&sig_bytes)
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP sig BitString: {e}")))?
        .to_der()
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("OCSP sig DER: {e}")))?;

    let certs_seq_der = encode_tlv(0x30, responder_cert_der);
    let certs_tagged_der = encode_tlv(0xA0, &certs_seq_der);

    let mut basic_body = Vec::new();
    basic_body.extend_from_slice(&tbs_response_data_der);
    basic_body.extend_from_slice(&sig_alg_der);
    basic_body.extend_from_slice(&sig_bs_der);
    basic_body.extend_from_slice(&certs_tagged_der);
    let basic_ocsp_der = encode_tlv(0x30, &basic_body);

    let resp_bytes = OcspResponseBytes {
        response_type: parse_oid(OID_OCSP_BASIC)?,
        response: OctetString::new(basic_ocsp_der).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("OCSP responseBytes oct error: {e}"))
        })?,
    };
    let resp_bytes_der = resp_bytes.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("OCSP responseBytes DER: {e}"))
    })?;
    let resp_bytes_tagged = encode_tlv(0xA0, &resp_bytes_der);

    let mut ocsp_resp_body = vec![0x0A, 0x01, 0x00];
    ocsp_resp_body.extend_from_slice(&resp_bytes_tagged);
    Ok(encode_tlv(0x30, &ocsp_resp_body))
}

fn encode_tlv(tag: u8, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len() + 6);
    out.push(tag);
    let len = value.len();
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xFF {
        out.push(0x81);
        out.push(len as u8);
    } else if len <= 0xFFFF {
        out.push(0x82);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x84);
        out.extend_from_slice(&(len as u32).to_be_bytes());
    }
    out.extend_from_slice(value);
    out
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

// ============================================================================
// Cryptographic Verifiers for RFC 3161 TimeStampToken & RFC 6960 OCSPResponse
// ============================================================================

struct VerifiedTspToken {
    tst_info: Rfc3161TstInfo,
    gen_time_unix: u64,
    token_der: Vec<u8>,
}

/// Parses `TSTInfo` supporting optional trailing RFC 3161 fields (`accuracy`, `ordering`, `nonce`,
/// `tsa`, `extensions`).
fn decode_rfc3161_tst_info(tst_der: &[u8]) -> Result<Rfc3161TstInfo, CryptoGostError> {
    let mut reader = SliceReader::new(tst_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid TSTInfo DER slice: {e}"))
    })?;
    let tst = reader
        .sequence(|seq| {
            let version = Uint::decode(seq)?;
            let policy = ObjectIdentifier::decode(seq)?;
            let message_imprint = Rfc3161MessageImprint::decode(seq)?;
            let serial_number = Uint::decode(seq)?;
            let gen_time = GeneralizedTime::decode(seq)?;
            // Consume any valid optional trailing RFC 3161 fields cleanly.
            while !seq.is_finished() {
                let _ = Any::decode(seq)?;
            }
            Ok(Rfc3161TstInfo {
                version,
                policy,
                message_imprint,
                serial_number,
                gen_time,
            })
        })
        .map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("invalid RFC 3161 TSTInfo ASN.1: {e}"))
        })?;
    if !reader.is_finished() {
        return Err(CryptoGostError::CadesTspOcspInvalid(
            "trailing bytes after RFC 3161 TSTInfo".to_owned(),
        ));
    }
    Ok(tst)
}

/// Unwraps either a direct CMS `TimeStampToken` (`ContentInfo`) or an RFC 3161 `TimeStampResp`
/// wrapping a `TimeStampToken`. Bare unsigned `TSTInfo` is strictly rejected.
fn extract_timestamp_token_content_info(
    raw_der: &[u8],
) -> Result<(ContentInfo, Vec<u8>), CryptoGostError> {
    if let Ok(ci) = ContentInfo::from_der(raw_der)
        && ci.content_type.to_string() == OID_ID_SIGNED_DATA
    {
        return Ok((ci, raw_der.to_vec()));
    }

    // Also support RFC 3161 `TimeStampResp ::= SEQUENCE { status PKIStatusInfo, timeStampToken ContentInfo OPTIONAL }`.
    let mut reader = SliceReader::new(raw_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid RFC 3161 TSP DER: {e}"))
    })?;
    let token_res: Result<(u8, ContentInfo, Vec<u8>), der::Error> = reader.sequence(|seq| {
        // PKIStatusInfo ::= SEQUENCE { status INTEGER, ... }
        let status_byte = seq.sequence(|st_seq| {
            let status_int = Uint::decode(st_seq)?;
            while !st_seq.is_finished() {
                let _ = Any::decode(st_seq)?;
            }
            Ok(status_int.as_bytes().last().copied().unwrap_or(255))
        })?;
        let token_any = Any::decode(seq)?;
        let token_bytes = token_any.to_der()?;
        let ci = ContentInfo::from_der(&token_bytes)?;
        Ok((status_byte, ci, token_bytes))
    });
    match token_res {
        Ok((status, ci, token_bytes))
            if (status == 0 || status == 1)
                && ci.content_type.to_string() == OID_ID_SIGNED_DATA =>
        {
            Ok((ci, token_bytes))
        }
        _ => Err(CryptoGostError::CadesTspOcspInvalid(
            "RFC 3161 TSP payload must be a signed CMS TimeStampToken (bare unsigned TSTInfo is forbidden)"
                .to_owned(),
        )),
    }
}

/// Cryptographically verifies a signed RFC 3161 `TimeStampToken` (GOST R 34.10-2012 signature,
/// `id-ct-TSTInfo` encapsulation, `messageDigest`, TSA EKU `id-kp-timeStamping`, and TSA X.509
/// certificate chain at `genTime`).
fn verify_signed_rfc3161_token(
    raw_der: &[u8],
    intermediates_der: &[Vec<u8>],
    trusted_roots_der: &[Vec<u8>],
    label: &str,
) -> Result<VerifiedTspToken, CryptoGostError> {
    let (content_info, token_der) = extract_timestamp_token_content_info(raw_der)?;
    let sd_bytes = content_info.content.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("{label}: SignedData extract error: {e}"))
    })?;
    let signed_data = SignedData::from_der(&sd_bytes).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("{label}: invalid CMS SignedData: {e}"))
    })?;

    if signed_data.encap_content_info.econtent_type.to_string() != OID_ID_CT_TST_INFO {
        return Err(CryptoGostError::CadesTspOcspInvalid(format!(
            "{label}: expected eContentType id-ct-TSTInfo ({OID_ID_CT_TST_INFO}), got {}",
            signed_data.encap_content_info.econtent_type
        )));
    }
    let econtent_any = signed_data
        .encap_content_info
        .econtent
        .as_ref()
        .ok_or_else(|| {
            CryptoGostError::CadesTspOcspInvalid(format!(
                "{label}: TimeStampToken missing encapsulated TSTInfo"
            ))
        })?;
    let econtent_oct = OctetString::from_der(&econtent_any.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("{label}: eContent encode error: {e}"))
    })?)
    .map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("{label}: eContent is not OCTET STRING: {e}"))
    })?;
    let tst_info_der = econtent_oct.as_bytes();
    let tst_info = decode_rfc3161_tst_info(tst_info_der)?;
    let gen_time_unix = tst_info.gen_time.to_unix_duration().as_secs();

    let signer_info = signed_data.signer_infos.0.iter().next().ok_or_else(|| {
        CryptoGostError::CadesTspOcspInvalid(format!("{label}: TimeStampToken has no SignerInfo"))
    })?;

    let digest_alg_oid = signer_info.digest_alg.oid.to_string();
    let is_512 = match digest_alg_oid.as_str() {
        OID_STREEBOG_256 => false,
        OID_STREEBOG_512 => true,
        other => {
            return Err(CryptoGostError::CadesTspOcspInvalid(format!(
                "{label}: unsupported TSA digest OID '{other}'"
            )));
        }
    };
    let sig_alg_oid = signer_info.signature_algorithm.oid.to_string();
    let allowed_sig_oids = if is_512 {
        [OID_GOST3410_2012_512, OID_GOST3410_2012_512_SIG]
    } else {
        [OID_GOST3410_2012_256, OID_GOST3410_2012_256_SIG]
    };
    if !allowed_sig_oids.contains(&sig_alg_oid.as_str()) {
        return Err(CryptoGostError::CadesTspOcspInvalid(format!(
            "{label}: TSA signature algorithm '{sig_alg_oid}' incompatible with digest '{digest_alg_oid}'"
        )));
    }

    let tsa_cert = find_signer_certificate(&signed_data, signer_info).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("{label}: TSA certificate lookup failed: {e}"))
    })?;
    let tsa_cert_der = tsa_cert.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("{label}: TSA cert DER error: {e}"))
    })?;
    let tsa_pubkey = extract_gost_public_key(&tsa_cert).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("{label}: invalid TSA GOST public key: {e}"))
    })?;

    let expected_tst_digest: Vec<u8> = if is_512 {
        streebog_512(tst_info_der).to_vec()
    } else {
        streebog_256(tst_info_der).to_vec()
    };

    let signed_digest: Vec<u8> = if let Some(ref signed_attrs) = signer_info.signed_attrs {
        let mut saw_md = false;
        for attr in signed_attrs.iter() {
            let oid = attr.oid.to_string();
            if oid == OID_MESSAGE_DIGEST {
                let first_val = attr.values.iter().next().ok_or_else(|| {
                    CryptoGostError::CadesTspOcspInvalid(format!(
                        "{label}: TSA messageDigest attribute empty"
                    ))
                })?;
                let md_oct = OctetString::from_der(&first_val.to_der().map_err(|e| {
                    CryptoGostError::CadesTspOcspInvalid(format!(
                        "{label}: TSA messageDigest DER error: {e}"
                    ))
                })?)
                .map_err(|e| {
                    CryptoGostError::CadesTspOcspInvalid(format!(
                        "{label}: invalid TSA messageDigest OCTET STRING: {e}"
                    ))
                })?;
                if !bool::from(md_oct.as_bytes().ct_eq(&expected_tst_digest)) {
                    return Err(CryptoGostError::CadesTspOcspInvalid(format!(
                        "{label}: TSA messageDigest does not match encapsulated TSTInfo"
                    )));
                }
                saw_md = true;
            } else if oid == OID_CONTENT_TYPE
                && let Some(first_val) = attr.values.iter().next()
                && let Ok(ct_der) = first_val.to_der()
                && let Ok(ct_oid) = ObjectIdentifier::from_der(&ct_der)
                && ct_oid.to_string() != OID_ID_CT_TST_INFO
            {
                return Err(CryptoGostError::CadesTspOcspInvalid(format!(
                    "{label}: TSA contentType attribute '{ct_oid}' != id-ct-TSTInfo"
                )));
            }
        }
        if !saw_md {
            return Err(CryptoGostError::CadesTspOcspInvalid(format!(
                "{label}: TSA signedAttrs missing mandatory messageDigest"
            )));
        }
        let attrs_der = signed_attrs.to_der().map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("{label}: TSA signedAttrs DER error: {e}"))
        })?;
        if is_512 {
            streebog_512(&attrs_der).to_vec()
        } else {
            streebog_256(&attrs_der).to_vec()
        }
    } else {
        expected_tst_digest
    };

    verify_gost_digest_signature(
        &tsa_pubkey,
        &signed_digest,
        signer_info.signature.as_bytes(),
    )
    .map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!(
            "{label}: TSA GOST signature verification failed: {e}"
        ))
    })?;

    // Per RFC 3161 §2.3, TSA certificate MUST carry ExtendedKeyUsage `id-kp-timeStamping`.
    let has_ts_eku = cert_has_eku(&tsa_cert, OID_EKU_TIME_STAMPING).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("{label}: TSA EKU parse error: {e}"))
    })?;
    if !has_ts_eku {
        return Err(CryptoGostError::CadesTspOcspInvalid(format!(
            "{label}: TSA certificate missing mandatory id-kp-timeStamping EKU (RFC 3161 §2.3)"
        )));
    }

    // Collect embedded certs from SignedData + caller intermediates to validate TSA chain at genTime.
    let mut tsa_inters = intermediates_der.to_vec();
    if let Some(ref embedded) = signed_data.certificates {
        for choice in embedded.0.iter() {
            if let CertificateChoices::Certificate(c) = choice
                && let Ok(c_der) = c.to_der()
                && c_der != tsa_cert_der
            {
                tsa_inters.push(c_der);
            }
        }
    }
    verify_cert_chain_gost(&tsa_cert_der, &tsa_inters, trusted_roots_der, gen_time_unix).map_err(
        |e| {
            CryptoGostError::CadesTspOcspInvalid(format!(
                "{label}: TSA certificate chain untrusted or expired at genTime={gen_time_unix}: {e}"
            ))
        },
    )?;

    Ok(VerifiedTspToken {
        tst_info,
        gen_time_unix,
        token_der,
    })
}

enum ResponderId {
    ByName(x509_cert::name::Name),
    ByKey(Vec<u8>),
}

struct ParsedSingleResponse {
    cert_id: OcspCertId,
    status: OcspCertStatus,
    this_update_unix: u64,
    next_update_unix: Option<u64>,
}

struct ParsedResponseData {
    responder_id: ResponderId,
    produced_at_unix: u64,
    responses: Vec<ParsedSingleResponse>,
}

fn decode_response_data(tbs_der: &[u8]) -> Result<ParsedResponseData, CryptoGostError> {
    let mut reader = SliceReader::new(tbs_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid OCSP ResponseData slice: {e}"))
    })?;
    reader
        .sequence(|seq| {
            // Optional version [0] EXPLICIT Version DEFAULT v1
            if seq.peek_tag().ok()
                == Some(Tag::ContextSpecific {
                    constructed: true,
                    number: TagNumber::N0,
                })
            {
                let _ = Any::decode(seq)?;
            }

            // ResponderID ::= CHOICE { byName [1] Name, byKey [2] KeyHash }
            let rid_tag = seq.peek_tag()?;
            let responder_id = match rid_tag {
                Tag::ContextSpecific {
                    constructed: true,
                    number: TagNumber::N1,
                } => {
                    let name: x509_cert::name::Name = seq
                        .context_specific(TagNumber::N1, TagMode::Explicit)?
                        .ok_or_else(|| {
                            der::Error::new(
                                der::ErrorKind::TagUnexpected {
                                    expected: Some(rid_tag),
                                    actual: rid_tag,
                                },
                                seq.position(),
                            )
                        })?;
                    ResponderId::ByName(name)
                }
                Tag::ContextSpecific {
                    constructed: true,
                    number: TagNumber::N2,
                } => {
                    let key_hash: OctetString = seq
                        .context_specific(TagNumber::N2, TagMode::Explicit)?
                        .ok_or_else(|| {
                            der::Error::new(
                                der::ErrorKind::TagUnexpected {
                                    expected: Some(rid_tag),
                                    actual: rid_tag,
                                },
                                seq.position(),
                            )
                        })?;
                    ResponderId::ByKey(key_hash.as_bytes().to_vec())
                }
                other => {
                    return Err(der::Error::new(
                        der::ErrorKind::TagUnexpected {
                            expected: None,
                            actual: other,
                        },
                        seq.position(),
                    ));
                }
            };

            let produced_at = GeneralizedTime::decode(seq)?;
            let produced_at_unix = produced_at.to_unix_duration().as_secs();

            // responses SEQUENCE OF SingleResponse
            let responses = seq.sequence(|resps_seq| {
                let mut list = Vec::new();
                while !resps_seq.is_finished() {
                    let single = resps_seq.sequence(|sr_seq| {
                        let cert_id = OcspCertId::decode(sr_seq)?;
                        // CertStatus ::= CHOICE { good [0] IMPLICIT NULL, revoked [1] IMPLICIT RevokedInfo, unknown [2] IMPLICIT UnknownInfo }
                        let status_any = Any::decode(sr_seq)?;
                        let status = match status_any.tag() {
                            Tag::ContextSpecific {
                                constructed: false,
                                number: TagNumber::N0,
                            } => OcspCertStatus::Good,
                            Tag::ContextSpecific {
                                number: TagNumber::N1,
                                ..
                            } => OcspCertStatus::Revoked,
                            Tag::ContextSpecific {
                                number: TagNumber::N2,
                                ..
                            } => OcspCertStatus::Unknown,
                            other => {
                                return Err(der::Error::new(
                                    der::ErrorKind::TagUnexpected {
                                        expected: None,
                                        actual: other,
                                    },
                                    sr_seq.position(),
                                ));
                            }
                        };
                        let this_update = GeneralizedTime::decode(sr_seq)?;
                        let this_update_unix = this_update.to_unix_duration().as_secs();
                        let mut next_update_unix = None;
                        if sr_seq.peek_tag().ok()
                            == Some(Tag::ContextSpecific {
                                constructed: true,
                                number: TagNumber::N0,
                            })
                        {
                            let nu: Option<GeneralizedTime> =
                                sr_seq.context_specific(TagNumber::N0, TagMode::Explicit)?;
                            next_update_unix = nu.map(|t| t.to_unix_duration().as_secs());
                        }
                        // Consume optional singleExtensions [1] EXPLICIT Extensions
                        while !sr_seq.is_finished() {
                            let _ = Any::decode(sr_seq)?;
                        }
                        Ok(ParsedSingleResponse {
                            cert_id,
                            status,
                            this_update_unix,
                            next_update_unix,
                        })
                    })?;
                    list.push(single);
                }
                Ok(list)
            })?;

            // Consume optional responseExtensions [1] EXPLICIT Extensions
            while !seq.is_finished() {
                let _ = Any::decode(seq)?;
            }

            Ok(ParsedResponseData {
                responder_id,
                produced_at_unix,
                responses,
            })
        })
        .map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("invalid OCSP ResponseData ASN.1: {e}"))
        })
}

fn compute_ocsp_hash(alg_oid: &str, data: &[u8]) -> Result<Vec<u8>, CryptoGostError> {
    match alg_oid {
        OID_STREEBOG_256 => Ok(streebog_256(data).to_vec()),
        OID_STREEBOG_512 => Ok(streebog_512(data).to_vec()),
        OID_SHA256 => Ok(Sha256::digest(data).to_vec()),
        OID_SHA1 => Ok(sha1_digest(data).to_vec()),
        other => Err(CryptoGostError::CadesTspOcspInvalid(format!(
            "unsupported OCSP CertID hash algorithm OID '{other}'"
        ))),
    }
}

/// Cryptographically verifies a standards-compliant RFC 6960 §4.2.1 `OCSPResponse`
/// (`BasicOCSPResponse`), validating responder signature, responder trust/EKU at `producedAt`,
/// `CertID` match against `(signer_cert, signer_issuer_cert)`, `CertStatus::Good`, and validity
/// interval covering `t_sig_unix`.
fn verify_signed_rfc6960_ocsp(
    ocsp_der: &[u8],
    signer_cert_der: &[u8],
    signer_issuer_der: &[u8],
    intermediates_der: &[Vec<u8>],
    trusted_roots_der: &[Vec<u8>],
    t_sig_unix: u64,
) -> Result<OcspCertStatus, CryptoGostError> {
    let signer_cert = Certificate::from_der(signer_cert_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid signer cert DER: {e}"))
    })?;
    let signer_issuer_cert = Certificate::from_der(signer_issuer_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid signer issuer cert DER: {e}"))
    })?;

    let mut outer_reader = SliceReader::new(ocsp_der).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid RFC 6960 OCSPResponse slice: {e}"))
    })?;
    let basic_der = outer_reader
        .sequence(|seq| {
            // responseStatus ENUMERATED (tag 0x0A)
            let status_any = Any::decode(seq)?;
            if status_any.tag() != Tag::Enumerated {
                return Err(der::Error::new(
                    der::ErrorKind::TagUnexpected {
                        expected: Some(Tag::Enumerated),
                        actual: status_any.tag(),
                    },
                    seq.position(),
                ));
            }
            if status_any.value() != [0u8] {
                return Err(der::Error::new(der::ErrorKind::Value { tag: Tag::Enumerated }, seq.position()));
            }
            // responseBytes [0] EXPLICIT ResponseBytes
            let resp_bytes: OcspResponseBytes = seq
                .context_specific(TagNumber::N0, TagMode::Explicit)?
                .ok_or_else(|| {
                    der::Error::new(
                        der::ErrorKind::TagUnexpected {
                            expected: Some(Tag::ContextSpecific {
                                constructed: true,
                                number: TagNumber::N0,
                            }),
                            actual: Tag::Null,
                        },
                        seq.position(),
                    )
                })?;
            Ok(resp_bytes)
        })
        .map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!(
                "invalid RFC 6960 OCSPResponse (unsigned or non-standard OCSP payload rejected): {e}"
            ))
        })?;

    if basic_der.response_type.to_string() != OID_OCSP_BASIC {
        return Err(CryptoGostError::CadesTspOcspInvalid(format!(
            "unsupported OCSP responseType '{}' (expected id-pkix-ocsp-basic {OID_OCSP_BASIC})",
            basic_der.response_type
        )));
    }

    // Parse BasicOCSPResponse ::= SEQUENCE { tbsResponseData, signatureAlgorithm, signature, certs [0] EXPLICIT OPTIONAL }
    let mut basic_reader = SliceReader::new(basic_der.response.as_bytes()).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid BasicOCSPResponse slice: {e}"))
    })?;
    let (tbs_der, sig_alg, sig_bits, embedded_certs_der) = basic_reader
        .sequence(|seq| {
            let tbs_any = Any::decode(seq)?;
            let tbs_bytes = tbs_any.to_der()?;
            let sig_alg = AlgorithmIdentifierOwned::decode(seq)?;
            let sig_bits = BitString::decode(seq)?;
            let mut certs = Vec::new();
            if seq.peek_tag().ok()
                == Some(Tag::ContextSpecific {
                    constructed: true,
                    number: TagNumber::N0,
                })
            {
                let inner_certs: Option<Vec<Certificate>> =
                    seq.context_specific(TagNumber::N0, TagMode::Explicit)?;
                if let Some(cert_list) = inner_certs {
                    for c in cert_list {
                        certs.push(c.to_der()?);
                    }
                }
            }
            Ok((tbs_bytes, sig_alg, sig_bits, certs))
        })
        .map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("invalid BasicOCSPResponse ASN.1: {e}"))
        })?;

    let resp_data = decode_response_data(&tbs_der)?;

    // Build candidate responder cert pool: embedded certs + intermediates + trusted roots + signer issuer.
    let mut candidate_certs: Vec<Vec<u8>> = Vec::new();
    candidate_certs.extend(embedded_certs_der.iter().cloned());
    candidate_certs.push(signer_issuer_der.to_vec());
    candidate_certs.extend(intermediates_der.iter().cloned());
    candidate_certs.extend(trusted_roots_der.iter().cloned());

    let mut matched_responder: Option<(Vec<u8>, Certificate)> = None;
    for cand_der in &candidate_certs {
        let Ok(cand_cert) = Certificate::from_der(cand_der) else {
            continue;
        };
        let is_match = match &resp_data.responder_id {
            ResponderId::ByName(name) => cand_cert.tbs_certificate.subject == *name,
            ResponderId::ByKey(key_hash) => {
                let raw_pk = cand_cert
                    .tbs_certificate
                    .subject_public_key_info
                    .subject_public_key
                    .raw_bytes();
                let sha1_h = sha1_digest(raw_pk);
                let sb256_h = streebog_256(raw_pk);
                let sha256_h = Sha256::digest(raw_pk);
                bool::from(sha1_h.as_slice().ct_eq(key_hash.as_slice()))
                    || bool::from(sb256_h.as_slice().ct_eq(key_hash.as_slice()))
                    || bool::from(sha256_h.as_slice().ct_eq(key_hash.as_slice()))
            }
        };
        if is_match {
            matched_responder = Some((cand_der.clone(), cand_cert));
            break;
        }
    }

    let (responder_der, responder_cert) = matched_responder.ok_or_else(|| {
        CryptoGostError::CadesTspOcspInvalid(
            "OCSP responder certificate matching responderID not found".to_owned(),
        )
    })?;

    // Verify BasicOCSPResponse GOST signature over exact tbsResponseData DER bytes.
    let responder_pubkey = extract_gost_public_key(&responder_cert).map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("invalid OCSP responder GOST key: {e}"))
    })?;
    let sig_alg_oid = sig_alg.oid.to_string();
    let is_512 = match sig_alg_oid.as_str() {
        OID_GOST3410_2012_256 | OID_GOST3410_2012_256_SIG => false,
        OID_GOST3410_2012_512 | OID_GOST3410_2012_512_SIG => true,
        other => {
            return Err(CryptoGostError::CadesTspOcspInvalid(format!(
                "unsupported OCSP signature algorithm OID '{other}'"
            )));
        }
    };
    let tbs_digest: Vec<u8> = if is_512 {
        streebog_512(&tbs_der).to_vec()
    } else {
        streebog_256(&tbs_der).to_vec()
    };
    verify_gost_digest_signature(&responder_pubkey, &tbs_digest, sig_bits.raw_bytes()).map_err(
        |e| {
            CryptoGostError::CadesTspOcspInvalid(format!(
                "OCSP BasicOCSPResponse GOST signature verification failed: {e}"
            ))
        },
    )?;

    // Verify OCSP responder authorization per RFC 6960 §4.2.2.2:
    // either the direct issuing CA of the signer cert, OR an authorized responder with
    // `id-kp-OCSPSigning` EKU whose chain anchors in trusted roots at `producedAt`.
    let mut ocsp_inters = intermediates_der.to_vec();
    for c_der in &embedded_certs_der {
        if c_der != &responder_der {
            ocsp_inters.push(c_der.clone());
        }
    }
    let (_, responder_issuer_der) = verify_cert_chain_gost_with_issuer(
        &responder_der,
        &ocsp_inters,
        trusted_roots_der,
        resp_data.produced_at_unix,
    )
    .map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!(
            "OCSP responder certificate chain invalid at producedAt={}: {e}",
            resp_data.produced_at_unix
        ))
    })?;

    if responder_der != signer_issuer_der {
        let has_ocsp_eku = cert_has_eku(&responder_cert, OID_EKU_OCSP_SIGNING).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("OCSP responder EKU error: {e}"))
        })?;
        if !has_ocsp_eku {
            return Err(CryptoGostError::CadesTspOcspInvalid(
                "delegated OCSP responder certificate missing id-kp-OCSPSigning EKU (RFC 6960 §4.2.2.2)"
                    .to_owned(),
            ));
        }
        if responder_issuer_der != signer_issuer_der {
            return Err(CryptoGostError::CadesTspOcspInvalid(
                "delegated OCSP responder was not issued by the signer certificate's CA (RFC 6960 §4.2.2.2)"
                    .to_owned(),
            ));
        }
    }

    // Match SingleResponse CertID against signer_cert + signer_issuer_cert.
    let issuer_name_der = signer_cert.tbs_certificate.issuer.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("signer issuer Name DER error: {e}"))
    })?;
    let issuer_key_bytes = signer_issuer_cert
        .tbs_certificate
        .subject_public_key_info
        .subject_public_key
        .raw_bytes();

    let mut matched_single: Option<&ParsedSingleResponse> = None;
    for sr in &resp_data.responses {
        if sr.cert_id.serial_number != signer_cert.tbs_certificate.serial_number {
            continue;
        }
        let alg_oid = sr.cert_id.hash_algorithm.oid.to_string();
        let expected_name_hash = compute_ocsp_hash(&alg_oid, &issuer_name_der)?;
        let expected_key_hash = compute_ocsp_hash(&alg_oid, issuer_key_bytes)?;
        if bool::from(
            sr.cert_id
                .issuer_name_hash
                .as_bytes()
                .ct_eq(&expected_name_hash),
        ) && bool::from(
            sr.cert_id
                .issuer_key_hash
                .as_bytes()
                .ct_eq(&expected_key_hash),
        ) {
            matched_single = Some(sr);
            break;
        }
    }

    let single = matched_single.ok_or_else(|| {
        CryptoGostError::CadesTspOcspInvalid(
            "OCSP response contains no SingleResponse matching signer certificate CertID"
                .to_owned(),
        )
    })?;

    if single.status != OcspCertStatus::Good {
        return Err(CryptoGostError::CadesTspOcspInvalid(format!(
            "OCSP certificate status at T_sig is {:?} (expected Good)",
            single.status
        )));
    }

    let next_upd = single.next_update_unix.ok_or_else(|| {
        CryptoGostError::CadesTspOcspInvalid(
            "OCSP SingleResponse missing mandatory nextUpdate".to_owned(),
        )
    })?;
    if t_sig_unix < single.this_update_unix || t_sig_unix > next_upd {
        return Err(CryptoGostError::CadesTspOcspInvalid(format!(
            "OCSP validity window [{}, {next_upd}] does not cover T_sig={t_sig_unix}",
            single.this_update_unix
        )));
    }

    Ok(single.status)
}

// ============================================================================
// Main Split CAdES Enhancer (`CAdES-X Long Type 1` & `CAdES-A` Restamping)
// ============================================================================

fn extract_attr_value_bytes(attr: &Attribute) -> Result<Vec<u8>, CryptoGostError> {
    let mut iter = attr.values.iter();
    let first = iter.next().ok_or_else(|| {
        CryptoGostError::CadesTspOcspInvalid(format!(
            "unsigned attribute {} has no value",
            attr.oid
        ))
    })?;
    if iter.next().is_some() {
        return Err(CryptoGostError::CadesTspOcspInvalid(format!(
            "unsigned attribute {} must have a unique value, found {}",
            attr.oid,
            attr.values.len()
        )));
    }
    let der_bytes = first.to_der().map_err(|e| {
        CryptoGostError::CadesTspOcspInvalid(format!("unsigned attribute DER error: {e}"))
    })?;
    // Unwrap OctetString if attribute was stored as OCTET STRING; otherwise keep raw ASN.1 DER (e.g. ContentInfo).
    if let Ok(oct) = OctetString::from_der(&der_bytes) {
        Ok(oct.as_bytes().to_vec())
    } else {
        Ok(der_bytes)
    }
}

fn find_unique_attr<'a>(
    attrs: &'a [Attribute],
    oid: &str,
    label: &str,
) -> Result<&'a Attribute, CryptoGostError> {
    let mut matches = attrs.iter().filter(|a| a.oid.to_string() == oid);
    let first = matches.next().ok_or_else(|| {
        CryptoGostError::CadesTspOcspInvalid(format!("existing CAdES container missing {label}"))
    })?;
    if matches.next().is_some() {
        return Err(CryptoGostError::CadesTspOcspInvalid(format!(
            "existing CAdES container contains duplicate {label} ({oid}) attributes"
        )));
    }
    Ok(first)
}

fn find_optional_unique_attr<'a>(
    attrs: &'a [Attribute],
    oid: &str,
    label: &str,
) -> Result<Option<&'a Attribute>, CryptoGostError> {
    let mut matches = attrs.iter().filter(|a| a.oid.to_string() == oid);
    let Some(first) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() {
        return Err(CryptoGostError::CadesTspOcspInvalid(format!(
            "existing CAdES container contains duplicate {label} ({oid}) attributes"
        )));
    }
    Ok(Some(first))
}

fn is_cades_proof_oid(oid: &str) -> bool {
    matches!(
        oid,
        OID_SIGNATURE_TIMESTAMP_TOKEN
            | OID_COMPLETE_CERT_REFS
            | OID_COMPLETE_REVOCATION_REFS
            | OID_CERT_VALUES
            | OID_REVOCATION_VALUES
            | OID_ESC_TIMESTAMP
            | OID_ARCHIVE_TIMESTAMP_V3
            | OID_ATS_HASH_INDEX_V3
    )
}

/// Verifies a client detached `CAdES-BES` (or already-enhanced `CAdES-X Long Type 1` / `CAdES-A`)
/// signature over untouched raw `content_bytes`, cryptographically verifies RFC 3161 signed
/// `TimeStampToken`s and RFC 6960 signed `OCSPResponse` against `trusted_roots_der_hex`, and
/// produces an archival `CAdES-X Long Type 1` (`1`) or `CAdES-A` (`2`) DER container.
///
/// When restamping an existing `CAdES-X Long Type 1` or `CAdES-A` container into `CadesAArchiveV3`,
/// all previously embedded unsigned attributes (including prior `archive-time-stamp-v3` tokens)
/// are preserved and strict chronological ordering across all archival stamps is enforced.
pub fn enhance_cades(
    content_bytes: &[u8],
    cades_input_der: &[u8],
    evidence: &TspOcspEvidenceBundle,
    target_profile: CadesTargetProfile,
) -> Result<EnhancedCadesResult, CryptoGostError> {
    if evidence.chain_certs_der_hex.len() > 8 {
        return Err(CryptoGostError::CadesTspOcspInvalid(
            "AIA certificate chain exceeds maximum of 8 links (ADR-035)".to_owned(),
        ));
    }
    if evidence.trusted_roots_der_hex.is_empty() {
        return Err(CryptoGostError::CadesTspOcspInvalid(
            "trusted_roots_der_hex is required to verify signer, TSA, and OCSP chains".to_owned(),
        ));
    }

    let mut trusted_roots_der = Vec::with_capacity(evidence.trusted_roots_der_hex.len());
    for hex_root in &evidence.trusted_roots_der_hex {
        let root_bytes = hex::decode(hex_root).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("invalid trusted root hex: {e}"))
        })?;
        let _ = Certificate::from_der(&root_bytes).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("malformed trusted root X.509 DER: {e}"))
        })?;
        trusted_roots_der.push(root_bytes);
    }

    let mut chain_certs_der = Vec::with_capacity(evidence.chain_certs_der_hex.len());
    for hex_cert in &evidence.chain_certs_der_hex {
        let cert_bytes = hex::decode(hex_cert).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("invalid chain cert hex: {e}"))
        })?;
        let _ = Certificate::from_der(&cert_bytes).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("malformed chain X.509 DER: {e}"))
        })?;
        chain_certs_der.push(cert_bytes);
    }

    // Step 1: Verify CAdES-BES core signature mathematically over exact untouched raw content bytes.
    let verified = verify_cades_bes_detached(content_bytes, cades_input_der)?;

    // Inspect any existing unsigned attributes on the primary SignerInfo.
    let existing_unsigned_attrs: Vec<Attribute> = verified
        .signed_data
        .signer_infos
        .0
        .iter()
        .next()
        .and_then(|si| si.unsigned_attrs.as_ref())
        .map(|set| set.iter().cloned().collect())
        .unwrap_or_default();

    let has_existing_xlong = existing_unsigned_attrs
        .iter()
        .any(|a| a.oid.to_string() == OID_SIGNATURE_TIMESTAMP_TOKEN)
        && existing_unsigned_attrs
            .iter()
            .any(|a| a.oid.to_string() == OID_ESC_TIMESTAMP)
        && existing_unsigned_attrs
            .iter()
            .any(|a| a.oid.to_string() == OID_REVOCATION_VALUES);

    let mut unsigned_list: Vec<Attribute>;
    let t_sig_unix: u64;
    let expected_sig_imprint: Vec<u8>;
    let ocsp_status: OcspCertStatus;
    let mut all_certs_der: Vec<Vec<u8>>;
    let latest_revocation_der: Vec<u8>;
    let mut latest_prev_ts_unix: u64;
    let mut existing_archive_count: usize = 0;

    if target_profile == CadesTargetProfile::CadesAArchiveV3 && has_existing_xlong {
        // --------------------------------------------------------------------
        // Archival Renewal / Restamping Path (preserves ALL prior proofs!)
        // --------------------------------------------------------------------
        unsigned_list = existing_unsigned_attrs.clone();

        // Extract and verify the unique preserved signatureTimeStampToken.
        let sig_ts_attr = find_unique_attr(
            &unsigned_list,
            OID_SIGNATURE_TIMESTAMP_TOKEN,
            "signatureTimeStampToken",
        )?;
        let sig_ts_bytes = extract_attr_value_bytes(sig_ts_attr)?;
        let verified_sig_ts = verify_signed_rfc3161_token(
            &sig_ts_bytes,
            &chain_certs_der,
            &trusted_roots_der,
            "existing signature-time-stamp",
        )?;
        t_sig_unix = verified_sig_ts.gen_time_unix;
        expected_sig_imprint = verify_tst_imprint_against_signature(
            &verified_sig_ts.tst_info,
            &verified.signature_value,
        )?;

        // Verify signer cert chain at original T_sig.
        let (_, signer_issuer_der) = verify_cert_chain_gost_with_issuer(
            &verified.signer_cert_der,
            &chain_certs_der,
            &trusted_roots_der,
            t_sig_unix,
        )
        .map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!(
                "signer certificate chain invalid at T_sig={t_sig_unix}: {e}"
            ))
        })?;

        // Extract & verify the unique preserved OCSP revocation value.
        let rev_attr = find_unique_attr(&unsigned_list, OID_REVOCATION_VALUES, "revocationValues")?;
        latest_revocation_der = extract_attr_value_bytes(rev_attr)?;
        ocsp_status = verify_signed_rfc6960_ocsp(
            &latest_revocation_der,
            &verified.signer_cert_der,
            &signer_issuer_der,
            &chain_certs_der,
            &trusted_roots_der,
            t_sig_unix,
        )?;

        // Collect existing certificates (signer + optional unique existing certValues) and full pool (+ new chain certs).
        let mut existing_certs_der = vec![verified.signer_cert_der.clone()];
        if let Some(cv_attr) =
            find_optional_unique_attr(&unsigned_list, OID_CERT_VALUES, "certValues")?
        {
            let cv_bytes = extract_attr_value_bytes(cv_attr)?;
            for c in unpack_length_prefixed(&cv_bytes) {
                if !existing_certs_der.contains(&c) {
                    existing_certs_der.push(c);
                }
            }
        }
        all_certs_der = existing_certs_der.clone();
        for c in &chain_certs_der {
            if !all_certs_der.contains(c) {
                all_certs_der.push(c.clone());
            }
        }

        // Verify unique preserved certificateRefs and revocationRefs bind to existing certValues & OCSP.
        let cert_refs_attr = find_unique_attr(
            &unsigned_list,
            OID_COMPLETE_CERT_REFS,
            "completeCertificateRefs",
        )?;
        let cert_refs_bytes = extract_attr_value_bytes(cert_refs_attr)?;
        let expected_cert_refs = build_hash_list_octets(&existing_certs_der);
        if !bool::from(cert_refs_bytes.as_slice().ct_eq(&expected_cert_refs)) {
            return Err(CryptoGostError::CadesTspOcspInvalid(
                "existing completeCertificateRefs does not match embedded certValues".to_owned(),
            ));
        }

        let rev_refs_attr = find_unique_attr(
            &unsigned_list,
            OID_COMPLETE_REVOCATION_REFS,
            "completeRevocationRefs",
        )?;
        let rev_refs_bytes = extract_attr_value_bytes(rev_refs_attr)?;
        let expected_rev_refs = streebog_256(&latest_revocation_der);
        if !bool::from(rev_refs_bytes.as_slice().ct_eq(&expected_rev_refs)) {
            return Err(CryptoGostError::CadesTspOcspInvalid(
                "existing completeRevocationRefs does not match embedded revocationValues"
                    .to_owned(),
            ));
        }

        // Extract & verify unique preserved ESC timestamp (attribute uniqueness, value uniqueness,
        // signature, chronology, AND exact messageImprint!).
        let esc_attr = find_unique_attr(&unsigned_list, OID_ESC_TIMESTAMP, "escTimeStamp")?;
        let esc_bytes = extract_attr_value_bytes(esc_attr)?;
        let verified_esc = verify_signed_rfc3161_token(
            &esc_bytes,
            &chain_certs_der,
            &trusted_roots_der,
            "existing esc-time-stamp",
        )?;
        if verified_esc
            .tst_info
            .message_imprint
            .hash_algorithm
            .oid
            .to_string()
            != OID_STREEBOG_256
        {
            return Err(CryptoGostError::CadesTspOcspInvalid(
                "existing esc-time-stamp messageImprint algorithm must be Streebog-256".to_owned(),
            ));
        }
        let expected_esc_imprint = compute_esc_timestamp_imprint(
            &verified.signature_value,
            &verified_sig_ts.token_der,
            &cert_refs_bytes,
            &rev_refs_bytes,
        );
        if !bool::from(
            verified_esc
                .tst_info
                .message_imprint
                .hashed_message
                .as_bytes()
                .ct_eq(&expected_esc_imprint),
        ) {
            return Err(CryptoGostError::CadesTspOcspInvalid(
                "existing esc-time-stamp messageImprint does not match (signature || sigTS || certRefs || revRefs)"
                    .to_owned(),
            ));
        }
        if verified_esc.gen_time_unix < t_sig_unix {
            return Err(CryptoGostError::CadesTspOcspInvalid(
                "existing esc-time-stamp genTime precedes signature-time-stamp genTime".to_owned(),
            ));
        }
        latest_prev_ts_unix = verified_esc.gen_time_unix;

        // Verify ALL previously embedded archive-time-stamp-v3 + ATSHashIndexV3 pairs in strict
        // chronological order, cryptographically binding every prior archive stamp's messageImprint
        // to the document content, certificates, revocation proof, and exact prior unsigned attrs!
        let mut base_attrs: Vec<Attribute> = Vec::new();
        let mut prev_arch_entries: Vec<(Attribute, VerifiedTspToken)> = Vec::new();
        let mut prev_ats_entries: Vec<(Attribute, Vec<u8>, bool)> = Vec::new();

        for attr in &unsigned_list {
            let oid = attr.oid.to_string();
            if oid == OID_ARCHIVE_TIMESTAMP_V3 {
                let prev_arch_bytes = extract_attr_value_bytes(attr)?;
                let prev_arch = verify_signed_rfc3161_token(
                    &prev_arch_bytes,
                    &chain_certs_der,
                    &trusted_roots_der,
                    "previous archive-time-stamp-v3",
                )?;
                prev_arch_entries.push((attr.clone(), prev_arch));
            } else if oid == OID_ATS_HASH_INDEX_V3 {
                let ats_bytes = extract_attr_value_bytes(attr)?;
                prev_ats_entries.push((attr.clone(), ats_bytes, false));
            } else {
                base_attrs.push(attr.clone());
            }
        }

        if prev_arch_entries.len() != prev_ats_entries.len() {
            return Err(CryptoGostError::CadesTspOcspInvalid(format!(
                "mismatch between previous archive-time-stamp-v3 count ({}) and ATSHashIndexV3 count ({})",
                prev_arch_entries.len(),
                prev_ats_entries.len()
            )));
        }

        prev_arch_entries.sort_by_key(|(_, tok)| tok.gen_time_unix);

        let content_digest = streebog_256(content_bytes);
        let signer_cert_hash = streebog_256(&verified.signer_cert_der);
        let rev_hash = streebog_256(&latest_revocation_der);
        let mut known_cert_hashes: Vec<[u8; 32]> =
            all_certs_der.iter().map(|c| streebog_256(c)).collect();
        if let Some(ref embedded) = verified.signed_data.certificates {
            for choice in embedded.0.iter() {
                if let CertificateChoices::Certificate(c) = choice
                    && let Ok(c_der) = c.to_der()
                {
                    let h = streebog_256(&c_der);
                    if !known_cert_hashes.contains(&h) {
                        known_cert_hashes.push(h);
                    }
                }
            }
        }

        let mut accumulated_attrs = base_attrs;
        for (arch_attr, prev_arch) in prev_arch_entries {
            if prev_arch.gen_time_unix <= latest_prev_ts_unix {
                return Err(CryptoGostError::CadesTspOcspInvalid(format!(
                    "previous archive-time-stamp-v3 genTime={} is not strictly after prior timestamp={latest_prev_ts_unix}",
                    prev_arch.gen_time_unix
                )));
            }
            if prev_arch
                .tst_info
                .message_imprint
                .hash_algorithm
                .oid
                .to_string()
                != OID_STREEBOG_256
            {
                return Err(CryptoGostError::CadesTspOcspInvalid(
                    "previous archive-time-stamp-v3 messageImprint algorithm must be Streebog-256"
                        .to_owned(),
                ));
            }

            let mut prior_set = SetOfVec::new();
            for a in &accumulated_attrs {
                prior_set.insert(a.clone()).map_err(|e| {
                    CryptoGostError::CadesTspOcspInvalid(format!(
                        "prior unsignedAttrs sort error: {e}"
                    ))
                })?;
            }
            let expected_prior_ua_hashes: Vec<[u8; 32]> = prior_set
                .iter()
                .map(|a| {
                    a.to_der().map(|b| streebog_256(&b)).map_err(|e| {
                        CryptoGostError::CadesTspOcspInvalid(format!(
                            "prior attr DER encode error: {e}"
                        ))
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;

            let mut matched_idx: Option<usize> = None;
            for (idx, (_, ats_bytes, used)) in prev_ats_entries.iter().enumerate() {
                if *used {
                    continue;
                }
                let mut combined = Vec::with_capacity(32 + ats_bytes.len());
                combined.extend_from_slice(&content_digest);
                combined.extend_from_slice(ats_bytes);
                let candidate_imprint = streebog_256(&combined);
                if bool::from(
                    prev_arch
                        .tst_info
                        .message_imprint
                        .hashed_message
                        .as_bytes()
                        .ct_eq(&candidate_imprint),
                ) {
                    matched_idx = Some(idx);
                    break;
                }
            }

            let ats_idx = matched_idx.ok_or_else(|| {
                CryptoGostError::CadesTspOcspInvalid(
                    "previous archive-time-stamp-v3 messageImprint does not match any ATSHashIndexV3 for this document"
                        .to_owned(),
                )
            })?;

            let (ats_attr, ats_bytes, used) = &mut prev_ats_entries[ats_idx];
            let ats_parsed = AtsHashIndexV3Der::from_der(ats_bytes).map_err(|e| {
                CryptoGostError::CadesTspOcspInvalid(format!(
                    "malformed previous ATSHashIndexV3 DER: {e}"
                ))
            })?;
            if ats_parsed.hash_ind_algorithm.oid.to_string() != OID_STREEBOG_256 {
                return Err(CryptoGostError::CadesTspOcspInvalid(
                    "previous ATSHashIndexV3 hashIndAlgorithm must be Streebog-256".to_owned(),
                ));
            }
            let has_signer_hash = ats_parsed
                .certificates_hash_index
                .iter()
                .any(|o| bool::from(o.as_bytes().ct_eq(&signer_cert_hash)));
            let all_certs_known = ats_parsed.certificates_hash_index.iter().all(|o| {
                known_cert_hashes
                    .iter()
                    .any(|kh| bool::from(o.as_bytes().ct_eq(kh)))
            });
            if !has_signer_hash || !all_certs_known {
                return Err(CryptoGostError::CadesTspOcspInvalid(
                    "previous ATSHashIndexV3 certificatesHashIndex does not match container certificates"
                        .to_owned(),
                ));
            }
            let has_rev_hash = ats_parsed
                .crls_hash_index
                .iter()
                .any(|o| bool::from(o.as_bytes().ct_eq(&rev_hash)));
            if !has_rev_hash {
                return Err(CryptoGostError::CadesTspOcspInvalid(
                    "previous ATSHashIndexV3 crlsHashIndex does not match container revocationValues"
                        .to_owned(),
                ));
            }
            if ats_parsed.unsigned_attrs_hash_index.len() != expected_prior_ua_hashes.len()
                || !ats_parsed
                    .unsigned_attrs_hash_index
                    .iter()
                    .zip(expected_prior_ua_hashes.iter())
                    .all(|(actual, expected)| bool::from(actual.as_bytes().ct_eq(expected)))
            {
                return Err(CryptoGostError::CadesTspOcspInvalid(
                    "previous ATSHashIndexV3 unsignedAttrsHashIndex does not match prior unsigned attributes"
                        .to_owned(),
                ));
            }

            *used = true;
            accumulated_attrs.push(ats_attr.clone());
            accumulated_attrs.push(arch_attr);
            latest_prev_ts_unix = prev_arch.gen_time_unix;
            existing_archive_count = existing_archive_count.saturating_add(1);
        }
    } else {
        // --------------------------------------------------------------------
        // Fresh CAdES-BES -> CAdES-X Long Type 1 (and optional initial CAdES-A)
        // --------------------------------------------------------------------
        let sig_tsp_raw = hex::decode(&evidence.signature_tsp_der_hex).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("invalid signature_tsp_der_hex: {e}"))
        })?;
        let verified_sig_ts = verify_signed_rfc3161_token(
            &sig_tsp_raw,
            &chain_certs_der,
            &trusted_roots_der,
            "signature-time-stamp",
        )?;
        expected_sig_imprint = verify_tst_imprint_against_signature(
            &verified_sig_ts.tst_info,
            &verified.signature_value,
        )?;
        t_sig_unix = verified_sig_ts.gen_time_unix;

        // Verify signer certificate chain & validity window strictly at trusted T_sig.
        let (_, signer_issuer_der) = verify_cert_chain_gost_with_issuer(
            &verified.signer_cert_der,
            &chain_certs_der,
            &trusted_roots_der,
            t_sig_unix,
        )
        .map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!(
                "signer certificate chain invalid or expired at T_sig={t_sig_unix}: {e}"
            ))
        })?;

        // Step 3: Decode and cryptographically verify RFC 6960 OCSP response (`CertStatus::Good`).
        let ocsp_der = hex::decode(&evidence.ocsp_response_der_hex).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("invalid ocsp_response_der_hex: {e}"))
        })?;
        ocsp_status = verify_signed_rfc6960_ocsp(
            &ocsp_der,
            &verified.signer_cert_der,
            &signer_issuer_der,
            &chain_certs_der,
            &trusted_roots_der,
            t_sig_unix,
        )?;

        // Step 4: Collect certificate values & refs (signer + AIA chain).
        all_certs_der = vec![verified.signer_cert_der.clone()];
        for c in &chain_certs_der {
            if !all_certs_der.contains(c) {
                all_certs_der.push(c.clone());
            }
        }

        let cert_refs_bytes = build_hash_list_octets(&all_certs_der);
        let rev_refs_bytes = streebog_256(&ocsp_der).to_vec();
        let cert_values_bytes = concat_length_prefixed(&all_certs_der);

        // Step 5: Verify signed RFC 3161 `id-aa-ets-escTimeStamp` (`.25`) — no silent downgrade!
        let esc_tsp_raw = hex::decode(&evidence.esc_tsp_der_hex).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("invalid esc_tsp_der_hex: {e}"))
        })?;
        let verified_esc = verify_signed_rfc3161_token(
            &esc_tsp_raw,
            &chain_certs_der,
            &trusted_roots_der,
            "esc-time-stamp",
        )?;
        if verified_esc
            .tst_info
            .message_imprint
            .hash_algorithm
            .oid
            .to_string()
            != OID_STREEBOG_256
        {
            return Err(CryptoGostError::CadesTspOcspInvalid(
                "ESC timestamp messageImprint algorithm must be Streebog-256".to_owned(),
            ));
        }
        let esc_imprint = compute_esc_timestamp_imprint(
            &verified.signature_value,
            &verified_sig_ts.token_der,
            &cert_refs_bytes,
            &rev_refs_bytes,
        );
        if !bool::from(
            verified_esc
                .tst_info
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
        if verified_esc.gen_time_unix < t_sig_unix {
            return Err(CryptoGostError::CadesTspOcspInvalid(
                "ESC timestamp genTime precedes signature-time-stamp genTime".to_owned(),
            ));
        }
        latest_prev_ts_unix = verified_esc.gen_time_unix;
        latest_revocation_der = ocsp_der;

        // Reject any pre-existing CAdES proof unsigned attributes on the fresh enhancement path so
        // unverified or duplicate proof attributes can never be sealed alongside newly added proofs.
        for existing in &existing_unsigned_attrs {
            let oid = existing.oid.to_string();
            if is_cades_proof_oid(&oid) {
                return Err(CryptoGostError::CadesTspOcspInvalid(format!(
                    "fresh CAdES enhancement input already contains conflicting proof attribute {oid}"
                )));
            }
        }
        // Preserve any non-conflicting existing unsigned attrs and add `.14`, `.21`, `.22`, `.23`, `.24`, `.25`.
        unsigned_list = existing_unsigned_attrs;
        unsigned_list.push(make_raw_der_attr(
            OID_SIGNATURE_TIMESTAMP_TOKEN,
            &verified_sig_ts.token_der,
        )?);
        unsigned_list.push(make_octet_attr(OID_COMPLETE_CERT_REFS, &cert_refs_bytes)?);
        unsigned_list.push(make_octet_attr(
            OID_COMPLETE_REVOCATION_REFS,
            &rev_refs_bytes,
        )?);
        unsigned_list.push(make_octet_attr(OID_CERT_VALUES, &cert_values_bytes)?);
        unsigned_list.push(make_octet_attr(
            OID_REVOCATION_VALUES,
            &latest_revocation_der,
        )?);
        unsigned_list.push(make_raw_der_attr(
            OID_ESC_TIMESTAMP,
            &verified_esc.token_der,
        )?);
    }

    let mut archive_ts_unix = None;
    let mut ats_hash_index_v3_hex = None;
    let mut archive_ts_count = existing_archive_count;

    if target_profile == CadesTargetProfile::CadesAArchiveV3 {
        let arch_hex = evidence.archive_tsp_der_hex.as_ref().ok_or_else(|| {
            CryptoGostError::CadesTspOcspInvalid(
                "CadesAArchiveV3 requires archive_tsp_der_hex".to_owned(),
            )
        })?;
        let arch_tsp_raw = hex::decode(arch_hex).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("invalid archive_tsp_der_hex: {e}"))
        })?;
        let verified_arch = verify_signed_rfc3161_token(
            &arch_tsp_raw,
            &chain_certs_der,
            &trusted_roots_der,
            "archive-time-stamp-v3",
        )?;

        // Canonicalize existing unsigned attributes in DER order (matching SetOfVec sorting)
        // so ATSHashIndexV3 binds EVERY previously embedded attribute including prior archive stamps.
        let mut canonical_prev_set = SetOfVec::new();
        for attr in &unsigned_list {
            canonical_prev_set.insert(attr.clone()).map_err(|e| {
                CryptoGostError::CadesTspOcspInvalid(format!("unsignedAttrs sort error: {e}"))
            })?;
        }
        let prev_attrs_der: Vec<Vec<u8>> = canonical_prev_set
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
            &latest_revocation_der,
            &prev_attrs_der,
        )?;

        if verified_arch
            .tst_info
            .message_imprint
            .hash_algorithm
            .oid
            .to_string()
            != OID_STREEBOG_256
        {
            return Err(CryptoGostError::CadesTspOcspInvalid(
                "CAdES-A archive-time-stamp-v3 messageImprint algorithm must be Streebog-256"
                    .to_owned(),
            ));
        }
        if !bool::from(
            verified_arch
                .tst_info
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

        if verified_arch.gen_time_unix <= latest_prev_ts_unix {
            return Err(CryptoGostError::CadesTspOcspInvalid(format!(
                "CAdES-A archive timestamp genTime={} must strictly increase beyond previous latest timestamp={latest_prev_ts_unix}",
                verified_arch.gen_time_unix
            )));
        }

        unsigned_list.push(make_octet_attr(OID_ATS_HASH_INDEX_V3, &ats_der)?);
        unsigned_list.push(make_raw_der_attr(
            OID_ARCHIVE_TIMESTAMP_V3,
            &verified_arch.token_der,
        )?);
        archive_ts_unix = Some(verified_arch.gen_time_unix);
        ats_hash_index_v3_hex = Some(hex::encode(expected_arch_imprint));
        archive_ts_count = archive_ts_count.saturating_add(1);
    }

    let mut unsigned_set = SetOfVec::new();
    for attr in unsigned_list {
        unsigned_set.insert(attr).map_err(|e| {
            CryptoGostError::CadesTspOcspInvalid(format!("unsignedAttrs insert error: {e}"))
        })?;
    }
    let unsigned_attr_count = unsigned_set.len();

    // Update primary SignerInfo with the accumulated unsigned attributes and re-encode DER.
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
            archive_ts_count,
            ocsp_status,
            content_digest_hex: verified.content_digest_hex,
            signature_imprint_hex: hex::encode(&expected_sig_imprint),
            ats_hash_index_v3_hex,
            unsigned_attr_count,
            chain_cert_count: all_certs_der.len(),
        },
    })
}

fn verify_tst_imprint_against_signature(
    tst: &Rfc3161TstInfo,
    signature_value: &[u8],
) -> Result<Vec<u8>, CryptoGostError> {
    let expected_sig_imprint: Vec<u8> =
        match tst.message_imprint.hash_algorithm.oid.to_string().as_str() {
            OID_STREEBOG_256 => streebog_256(signature_value).to_vec(),
            OID_STREEBOG_512 => streebog_512(signature_value).to_vec(),
            other => {
                return Err(CryptoGostError::CadesTspOcspInvalid(format!(
                    "TSP messageImprint uses non-Streebog OID '{other}'"
                )));
            }
        };
    if !bool::from(
        tst.message_imprint
            .hashed_message
            .as_bytes()
            .ct_eq(&expected_sig_imprint),
    ) {
        return Err(CryptoGostError::CadesTspOcspInvalid(
            "RFC 3161 TSP messageImprint does not match Streebog(signatureValue)".to_owned(),
        ));
    }
    Ok(expected_sig_imprint)
}

fn make_raw_der_attr(oid_str: &str, raw_asn1_der: &[u8]) -> Result<Attribute, CryptoGostError> {
    let any = Any::from_der(raw_asn1_der)
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("attr raw Any error: {e}")))?;
    let mut values = SetOfVec::new();
    values
        .insert(any)
        .map_err(|e| CryptoGostError::CadesTspOcspInvalid(format!("attr set insert error: {e}")))?;
    Ok(Attribute {
        oid: parse_oid(oid_str)?,
        values,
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

fn unpack_length_prefixed(raw: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 4 <= raw.len() {
        let len = u32::from_be_bytes([raw[pos], raw[pos + 1], raw[pos + 2], raw[pos + 3]]) as usize;
        pos += 4;
        if pos.saturating_add(len) > raw.len() {
            break;
        }
        out.push(raw[pos..pos + len].to_vec());
        pos += len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::sha1_digest;

    #[test]
    fn sha1_matches_fips_180_4_test_vectors() {
        assert_eq!(
            hex::encode(sha1_digest(b"")),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
        assert_eq!(
            hex::encode(sha1_digest(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex::encode(sha1_digest(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }
}
