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

use cms::signed_data::{SignerIdentifier, SignerInfo};
use der07::{
    Reader as _, Tag, Tagged as _,
    asn1::{Any, AnyRef, GeneralizedTime, ObjectIdentifier, OctetStringRef, UintRef},
};

fn invalid(reason: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", reason.to_string())
}

fn signed_data(ci: ContentInfo) -> Result<SignedData, ProblemDetails> {
    if ci.content_type.to_string() != "1.2.840.113549.1.7.2" {
        return Err(invalid("Expected CMS SignedData"));
    }
    ci.content.decode_as().map_err(invalid)
}

fn signer(sd: &SignedData) -> Result<&SignerInfo, ProblemDetails> {
    if sd.signer_infos.0.len() != 1 {
        return Err(invalid("Expected exactly one CMS signer"));
    }
    sd.signer_infos
        .0
        .get(0)
        .ok_or_else(|| invalid("Missing signer"))
}

// RFC 3161 permits fractional seconds. Preserve milliseconds and floor finer precision.
fn timestamp_ms(time: AnyRef<'_>) -> der07::Result<i64> {
    let bad_time = || Tag::GeneralizedTime.value_error();
    let value = time.value().strip_suffix(b"Z").ok_or_else(bad_time)?;
    if time.tag() != Tag::GeneralizedTime || value.len() < 14 {
        return Err(bad_time());
    }
    let mut whole = *b"00000000000000Z";
    whole[..14].copy_from_slice(&value[..14]);
    let mut millis = 0;
    if value.len() > 14 {
        let digits = value[14..].strip_prefix(b".").ok_or_else(bad_time)?;
        if digits.is_empty() || digits.ends_with(b"0") || !digits.iter().all(u8::is_ascii_digit) {
            return Err(bad_time());
        }
        for (d, scale) in digits.iter().zip([100, 10, 1]) {
            millis += i64::from(d - b'0') * scale;
        }
    }
    let base: GeneralizedTime = AnyRef::new(Tag::GeneralizedTime, &whole)?.decode_as()?;
    Ok(i64::try_from(base.to_unix_duration().as_millis()).map_err(|_| bad_time())? + millis)
}

fn timestamp_token(value: &Any) -> Result<(i64, SignedData), ProblemDetails> {
    let sd = signed_data(value.decode_as().map_err(invalid)?)?;
    signer(&sd)?;
    let content = &sd.encap_content_info;
    if content.econtent_type.to_string() != "1.2.840.113549.1.9.16.1.4" {
        return Err(invalid("Expected RFC 3161 TSTInfo"));
    }
    let raw: OctetStringRef<'_> = content
        .econtent
        .as_ref()
        .ok_or_else(|| invalid("Missing TSTInfo"))?
        .decode_as()
        .map_err(invalid)?;
    let ms = AnyRef::from_der(raw.as_bytes())
        .and_then(|info| {
            info.sequence(|r| {
                if r.decode::<u8>()? != 1 {
                    return Err(Tag::Integer.value_error());
                }
                r.decode::<ObjectIdentifier>()?;
                let imprint = r.decode::<AnyRef<'_>>()?;
                if imprint.tag() != Tag::Sequence {
                    return Err(Tag::Sequence.value_error());
                }
                r.decode::<UintRef<'_>>()?;
                let ms = timestamp_ms(r.decode()?)?;
                while !r.is_finished() {
                    r.decode::<AnyRef<'_>>()?;
                }
                Ok(ms)
            })
        })
        .map_err(invalid)?;
    Ok((ms, sd))
}

fn has_ocsp(value: &Any) -> der07::Result<bool> {
    // RevocationValues.ocspVals [1] EXPLICIT SEQUENCE OF BasicOCSPResponse.
    value.sequence(|r| {
        let mut found = false;
        while !r.is_finished() {
            let field: AnyRef<'_> = r.decode()?;
            if field.tag()
                == (Tag::ContextSpecific {
                    constructed: true,
                    number: der07::TagNumber::N1,
                })
            {
                found = AnyRef::from_der(field.value())?.sequence(|responses| {
                    let mut count = 0;
                    while !responses.is_finished() {
                        let basic: AnyRef<'_> = responses.decode()?;
                        basic.sequence(|r| {
                            let data: AnyRef<'_> = r.decode()?;
                            if data.tag() != Tag::Sequence || data.value().is_empty() {
                                return Err(Tag::Sequence.value_error());
                            }
                            r.decode::<cms::cert::x509::spki::AlgorithmIdentifierOwned>()?;
                            let signature: der07::asn1::BitStringRef<'_> = r.decode()?;
                            if signature.is_empty() {
                                return Err(Tag::BitString.value_error());
                            }
                            r.context_specific::<Vec<cms::cert::x509::Certificate>>(
                                der07::TagNumber::N0,
                                der07::TagMode::Explicit,
                            )?;
                            Ok(())
                        })?;
                        count += 1;
                    }
                    Ok(count > 0)
                })?;
            }
        }
        Ok(found)
    })
}

/// Inspects the detached signer and its own timestamp tokens. SKZI verifies their signatures.
pub fn inspect_cms_der(der_bytes: &[u8]) -> Result<CmsMetadata, ProblemDetails> {
    let sd = signed_data(ContentInfo::from_der(der_bytes).map_err(invalid)?)?;
    if sd.encap_content_info.econtent.is_some() {
        return Err(invalid("Attached CMS content is forbidden"));
    }
    let si = signer(&sd)?;
    let mut meta = CmsMetadata {
        digest_oid: si.digest_alg.oid.to_string(),
        content_digest_hex: String::new(),
        has_signing_cert_v2: false,
        has_cades_xlt1_attrs_21_to_25: false,
        has_ats_hash_index_v3: false,
        has_ocsp_response: false,
        t_sig_ms: None,
        archive_timestamp_v3_count: 0,
        tsa_cert_not_after_ms: Vec::new(),
        archive_gen_times_ms: Vec::new(),
        signer_inn: None,
        signer_snils: None,
        cert_serial_hex: String::new(),
        signer_thumbprint: String::new(),
        signature_value_digest: hex::encode(streebog_256(si.signature.as_bytes())),
    };
    for attr in si.signed_attrs.iter().flat_map(|attrs| attrs.iter()) {
        match attr.oid.to_string().as_str() {
            "1.2.840.113549.1.9.16.2.47" => {
                if meta.has_signing_cert_v2
                    || attr.values.len() != 1
                    || !attr
                        .values
                        .get(0)
                        .is_some_and(|v| v.tag() == Tag::Sequence && !v.value().is_empty())
                {
                    return Err(invalid("Invalid signingCertificateV2"));
                }
                meta.has_signing_cert_v2 = true;
            }
            "1.2.840.113549.1.9.4" => {
                if !meta.content_digest_hex.is_empty() || attr.values.len() != 1 {
                    return Err(invalid("Ambiguous messageDigest"));
                }
                let v = attr
                    .values
                    .get(0)
                    .ok_or_else(|| invalid("Missing messageDigest"))?;
                meta.content_digest_hex = hex::encode(
                    v.decode_as::<OctetStringRef<'_>>()
                        .map_err(invalid)?
                        .as_bytes(),
                );
            }
            _ => {}
        }
    }
    let mut present = [false; 5];
    for attr in si.unsigned_attrs.iter().flat_map(|attrs| attrs.iter()) {
        let oid = attr.oid.to_string();
        let value = attr
            .values
            .get(0)
            .ok_or_else(|| invalid("Missing unsigned attribute value"))?;
        match oid.as_str() {
            "1.2.840.113549.1.9.16.2.14" => {
                if meta.t_sig_ms.is_some() || attr.values.len() != 1 {
                    return Err(invalid("Ambiguous signature timestamp"));
                }
                let (ms, token) = timestamp_token(value)?;
                meta.t_sig_ms = Some(ms);
                record_tsa_expiry(&token, &mut meta)?;
            }
            "0.4.0.1733.2.4" => {
                for v in attr.values.iter() {
                    let (ms, token) = timestamp_token(v)?;
                    let indexed = signer(&token)?
                        .unsigned_attrs
                        .iter()
                        .flat_map(|a| a.iter())
                        .any(|a| {
                            a.oid.to_string() == "0.4.0.19122.1.5"
                                && a.values.get(0).is_some_and(|v| {
                                    v.tag() == Tag::Sequence && !v.value().is_empty()
                                })
                        });
                    meta.has_ats_hash_index_v3 = if meta.archive_timestamp_v3_count == 0 {
                        indexed
                    } else {
                        meta.has_ats_hash_index_v3 && indexed
                    };
                    meta.archive_timestamp_v3_count += 1;
                    meta.archive_gen_times_ms.push(ms);
                    record_tsa_expiry(&token, &mut meta)?;
                }
            }
            _ => {
                if let Some(n @ 21..=25) = oid
                    .strip_prefix("1.2.840.113549.1.9.16.2.")
                    .and_then(|s| s.parse::<usize>().ok())
                {
                    if present[n - 21]
                        || attr.values.len() != 1
                        || value.tag() != Tag::Sequence
                        || value.value().is_empty()
                    {
                        return Err(invalid("Malformed CAdES-X attribute"));
                    }
                    present[n - 21] = true;
                    if n == 24 {
                        meta.has_ocsp_response = has_ocsp(value).map_err(invalid)?;
                    }
                    if n == 25 {
                        let (_, token) = timestamp_token(value)?;
                        record_tsa_expiry(&token, &mut meta)?;
                    }
                }
            }
        }
    }
    meta.has_cades_xlt1_attrs_21_to_25 = present.into_iter().all(|p| p);
    if let Some(cert) = signer_certificate(&sd, si) {
        let tbs = &cert.tbs_certificate;
        meta.cert_serial_hex = hex::encode(tbs.serial_number.as_bytes());
        meta.signer_thumbprint = hex::encode(streebog_256(&cert.to_der().map_err(invalid)?));
        for attr in tbs.subject.0.iter().flat_map(|rdn| rdn.0.iter()) {
            let target = match attr.oid.to_string().as_str() {
                "1.2.643.3.131.1.1" | "1.2.643.100.4" => &mut meta.signer_inn,
                "1.2.643.100.3" => &mut meta.signer_snils,
                _ => continue,
            };
            *target = Some(
                std::str::from_utf8(attr.value.value())
                    .map_err(invalid)?
                    .to_owned(),
            );
        }
    }
    Ok(meta)
}

fn signer_certificate<'s>(
    sd: &'s SignedData,
    si: &SignerInfo,
) -> Option<&'s cms::cert::x509::Certificate> {
    sd.certificates.as_ref()?.0.iter().find_map(|choice| {
        let cms::cert::CertificateChoices::Certificate(cert) = choice else {
            return None;
        };
        let tbs = &cert.tbs_certificate;
        let matched = match &si.sid {
            SignerIdentifier::IssuerAndSerialNumber(id) => {
                id.issuer == tbs.issuer && id.serial_number == tbs.serial_number
            }
            SignerIdentifier::SubjectKeyIdentifier(id) => tbs
                .get::<cms::cert::x509::ext::pkix::SubjectKeyIdentifier>()
                .ok()
                .flatten()
                .is_some_and(|(_, ski)| ski == *id),
        };
        matched.then_some(cert)
    })
}

fn record_tsa_expiry(sd: &SignedData, meta: &mut CmsMetadata) -> Result<(), ProblemDetails> {
    if let Some(cert) = signer_certificate(sd, signer(sd)?) {
        let expiry = cert.tbs_certificate.validity.not_after.to_unix_duration();
        meta.tsa_cert_not_after_ms
            .push(i64::try_from(expiry.as_millis()).map_err(invalid)?);
    }
    Ok(())
}

/// Generation time and signing certificate expiry of the newest trusted TSA token.
/// The caller verifies the CMS against its original before trusting these values.
pub fn latest_tsa_window(der: &[u8]) -> Result<(i64, i64), ProblemDetails> {
    let sd = signed_data(ContentInfo::from_der(der).map_err(invalid)?)?;
    let mut latest = None;
    for attr in signer(&sd)?
        .unsigned_attrs
        .iter()
        .flat_map(|attrs| attrs.iter())
    {
        if !matches!(
            attr.oid.to_string().as_str(),
            "1.2.840.113549.1.9.16.2.14" | "1.2.840.113549.1.9.16.2.25" | "0.4.0.1733.2.4"
        ) {
            continue;
        }
        for value in attr.values.iter() {
            let (time, token) = timestamp_token(value)?;
            let cert = signer_certificate(&token, signer(&token)?)
                .ok_or_else(|| invalid("missing TSA signer certificate"))?;
            let expiry = i64::try_from(
                cert.tbs_certificate
                    .validity
                    .not_after
                    .to_unix_duration()
                    .as_millis(),
            )
            .map_err(invalid)?;
            if latest.is_none_or(|(t, _)| time > t) {
                latest = Some((time, expiry));
            }
        }
    }
    latest.ok_or_else(|| invalid("missing TSA timestamp"))
}
