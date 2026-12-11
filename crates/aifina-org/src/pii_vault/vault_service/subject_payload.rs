use super::*;

fn is_core_statutory_allowed_key(key: &str) -> bool {
    CORE_STATUTORY_ALLOWED_KEYS
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(key))
}

fn is_forbidden_nested_operational_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    if lower == "tel" {
        return true;
    }
    FORBIDDEN_NESTED_OPERATIONAL_TOKENS
        .iter()
        .any(|tok| lower.contains(tok))
}

fn check_no_nested_operational_keys(val: &ZeroizingPiiValue) -> Result<(), PiiVaultError> {
    match val {
        ZeroizingPiiValue::Object(entries) => {
            for (k, v) in entries {
                if is_forbidden_nested_operational_key(k.as_str()) {
                    return Err(PiiVaultError::InvalidIdentifier(format!(
                        "operational contact field '{}' must be stored in OPERATIONAL_PII, not CORE_PII",
                        k.as_str()
                    )));
                }
                check_no_nested_operational_keys(v)?;
            }
            Ok(())
        }
        ZeroizingPiiValue::Array(items) => {
            for item in items {
                check_no_nested_operational_keys(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Partitions a person's raw `piiPayload` UTF-8 JSON bytes into strictly separated, zeroizing
/// `(core_pii_json, operational_pii_json, blind_index_fields)` so statutory archive data
/// (`CORE_STATUTORY_DEK`) NEVER retains personal contacts (`phone`, `mobilePhone`, `email`,
/// `notes`, etc.) and intermediate plaintext strings are wiped automatically on drop (`Blocker 3`, `Major 7`).
#[allow(clippy::type_complexity)]
pub fn partition_person_pii_payload_bytes(
    raw_json_bytes: Option<&[u8]>,
) -> Result<
    (
        Zeroizing<Vec<u8>>,
        Zeroizing<Vec<u8>>,
        Vec<(BlindIndexFieldKind, Zeroizing<String>)>,
    ),
    PiiVaultError,
> {
    let parsed: Option<ZeroizingPiiValue> = match raw_json_bytes {
        Some(bytes) if !bytes.is_empty() => Some(serde_json::from_slice(bytes).map_err(|e| {
            PiiVaultError::InvalidIdentifier(format!("invalid person piiPayload JSON: {e}"))
        })?),
        _ => None,
    };
    let mut core_entries: Vec<(Zeroizing<String>, ZeroizingPiiValue)> = Vec::new();
    let mut opt_entries: Vec<(Zeroizing<String>, ZeroizingPiiValue)> = Vec::new();
    let mut blind_fields = Vec::new();

    match parsed {
        None | Some(ZeroizingPiiValue::Null) => {}
        Some(ZeroizingPiiValue::Object(top_entries)) => {
            let mut explicit_core: Option<Vec<(Zeroizing<String>, ZeroizingPiiValue)>> = None;
            let mut explicit_opt: Option<Vec<(Zeroizing<String>, ZeroizingPiiValue)>> = None;
            let mut remaining: Vec<(Zeroizing<String>, ZeroizingPiiValue)> = Vec::new();

            for (k, v) in top_entries {
                if k.as_str() == "core" {
                    if explicit_core.is_some() {
                        return Err(PiiVaultError::InvalidIdentifier(
                            "duplicate 'core' section in person piiPayload is forbidden".to_owned(),
                        ));
                    }
                    match v {
                        ZeroizingPiiValue::Null => {}
                        ZeroizingPiiValue::Object(entries) => explicit_core = Some(entries),
                        _ => {
                            return Err(PiiVaultError::InvalidIdentifier(
                                "explicit 'core' section in piiPayload must be a JSON object"
                                    .to_owned(),
                            ));
                        }
                    }
                } else if k.as_str() == "operational" {
                    if explicit_opt.is_some() {
                        return Err(PiiVaultError::InvalidIdentifier(
                            "duplicate 'operational' section in person piiPayload is forbidden"
                                .to_owned(),
                        ));
                    }
                    match v {
                        ZeroizingPiiValue::Null => {}
                        ZeroizingPiiValue::Object(entries) => explicit_opt = Some(entries),
                        _ => {
                            return Err(PiiVaultError::InvalidIdentifier(
                                "explicit 'operational' section in piiPayload must be a JSON object"
                                    .to_owned(),
                            ));
                        }
                    }
                } else {
                    remaining.push((k, v));
                }
            }

            // Blocker 3 root invariant: Apply the EXACT SAME strict statutory allowlist (plus
            // recursive nested operational-contact rejection) to explicit `"core"` entries!
            if let Some(core_sub) = explicit_core {
                for (k, v) in core_sub {
                    if !is_core_statutory_allowed_key(k.as_str()) {
                        return Err(PiiVaultError::InvalidIdentifier(format!(
                            "field '{}' is not on the statutory CORE_PII allowlist; operational/contact fields must be placed in OPERATIONAL_PII",
                            k.as_str()
                        )));
                    }
                    check_no_nested_operational_keys(&v)?;
                    upsert_zeroizing_entry(&mut core_entries, k, v);
                }
            }
            if let Some(opt_sub) = explicit_opt {
                for (k, v) in opt_sub {
                    upsert_zeroizing_entry(&mut opt_entries, k, v);
                }
            }
            for (k, v) in remaining {
                if is_core_statutory_allowed_key(k.as_str()) {
                    check_no_nested_operational_keys(&v)?;
                    upsert_zeroizing_entry(&mut core_entries, k, v);
                } else {
                    upsert_zeroizing_entry(&mut opt_entries, k, v);
                }
            }

            let extract_core_or_opt = |key: &str| -> Option<Zeroizing<String>> {
                find_entry_str(&core_entries, key)
                    .or_else(|| find_entry_str(&opt_entries, key))
                    .map(|s| Zeroizing::new(s.to_owned()))
            };
            let extract_opt = |key: &str| -> Option<Zeroizing<String>> {
                find_entry_str(&opt_entries, key).map(|s| Zeroizing::new(s.to_owned()))
            };

            if let Some(snils) = extract_core_or_opt("snils") {
                blind_fields.push((BlindIndexFieldKind::Snils11, snils));
            }
            if let Some(inn) = extract_core_or_opt("inn").or_else(|| extract_core_or_opt("innFl")) {
                blind_fields.push((BlindIndexFieldKind::InnFl12, inn));
            }
            if let Some(passport) = extract_core_or_opt("passport") {
                blind_fields.push((BlindIndexFieldKind::PassportHash, passport));
            }
            if let Some(phone) = extract_opt("phone")
                .or_else(|| extract_opt("mobile"))
                .or_else(|| extract_opt("mobilePhone"))
                .or_else(|| extract_opt("contactPhone"))
            {
                blind_fields.push((BlindIndexFieldKind::PhoneE164, phone));
            }
            if let Some(email) = extract_opt("email").or_else(|| extract_opt("workEmail")) {
                blind_fields.push((BlindIndexFieldKind::EmailNorm, email));
            }
        }
        Some(_) => {
            return Err(PiiVaultError::InvalidIdentifier(
                "person piiPayload must be a JSON object".to_owned(),
            ));
        }
    }

    let core_bytes = serialize_zeroizing_object_jcs(core_entries)?;
    let opt_bytes = serialize_zeroizing_object_jcs(opt_entries)?;
    Ok((core_bytes, opt_bytes, blind_fields))
}

/// Validates that a `CORE_PII` JSON payload contains ONLY statutory allowlisted top-level fields
/// and ZERO operational contact fields (`phone`, `mobilePhone`, `email`, `notes`, messengers, etc.)
/// even inside nested objects, wiping all intermediate plaintext strings on drop (`Blocker 3`, `Major 7`).
pub fn validate_core_pii_has_no_operational_fields(core_bytes: &[u8]) -> Result<(), PiiVaultError> {
    if core_bytes.is_empty() {
        return Ok(());
    }
    let val: ZeroizingPiiValue = serde_json::from_slice(core_bytes).map_err(|e| {
        PiiVaultError::InvalidIdentifier(format!("invalid CORE_PII JSON payload: {e}"))
    })?;
    match val {
        ZeroizingPiiValue::Object(entries) => {
            for (k, v) in &entries {
                if !is_core_statutory_allowed_key(k.as_str()) {
                    return Err(PiiVaultError::InvalidIdentifier(format!(
                        "field '{}' is not on the statutory CORE_PII allowlist; operational/contact fields must be stored in OPERATIONAL_PII",
                        k.as_str()
                    )));
                }
                check_no_nested_operational_keys(v)?;
            }
            Ok(())
        }
        _ => Err(PiiVaultError::InvalidIdentifier(
            "CORE_PII payload must be a JSON object".to_owned(),
        )),
    }
}
