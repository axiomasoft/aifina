use super::*;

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
