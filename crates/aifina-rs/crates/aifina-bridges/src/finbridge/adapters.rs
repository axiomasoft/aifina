use std::collections::BTreeMap;

use aifina_core::{OrgId, canonicalize_jcs_bytes, scan_json_strict};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, VerifyingKey};
use jsonschema::{Draft, Validator};
use serde::Deserialize;
use serde_json::Value;

use super::domain::{FactDetails, FactError};

const SCHEMA: &str = include_str!(
    "../../../../../../plan/examples/schemas/finbridge-accounting-fact.v1.schema.json"
);

/// Trust configuration selected by the caller before opening an envelope.
#[derive(Debug)]
pub struct TrustedSource {
    /// Local organization associated with the source.
    pub org_id: OrgId,
    /// Expected donor installation identifier.
    pub installation_ref: String,
    /// Expected donor environment.
    pub environment: String,
    /// Expected seller in this installation and environment.
    pub seller_ref: String,
    /// Public keys accepted for this source only, indexed by header kid.
    pub keys: BTreeMap<String, VerifyingKey>,
}

pub(super) fn schema() -> Result<Validator, FactError> {
    Validator::options()
        .with_draft(Draft::Draft202012)
        .should_validate_formats(true)
        .build(&serde_json::from_str(SCHEMA)?)
        .map_err(|e| FactError::SchemaDefinition(e.to_string()))
}

pub(super) struct Envelope {
    pub(super) wire: Value,
    pub(super) details: FactDetails,
    pub(super) canonical_bytes: Vec<u8>,
}

pub(super) fn authenticate(
    schema: &Validator,
    source: &TrustedSource,
    raw: &[u8],
    header: &str,
) -> Result<Envelope, FactError> {
    scan_json_strict(raw)?;
    let wire: Value = serde_json::from_slice(raw)?;
    let (kid, encoded) = header
        .strip_prefix("ed25519;kid=")
        .and_then(|tail| tail.split_once(";sig="))
        .ok_or(FactError::Header)?;
    if kid.is_empty() || !kid.bytes().all(|b| b.is_ascii_graphic() && b != b';') {
        return Err(FactError::Header);
    }
    let mut sig = [0; 64];
    if URL_SAFE_NO_PAD
        .decode_slice(encoded, &mut sig)
        .map_err(|_| FactError::Header)?
        != sig.len()
    {
        return Err(FactError::Header);
    }
    let key = source.keys.get(kid).ok_or(FactError::Untrusted)?;
    let canonical_bytes = canonicalize_jcs_bytes(&wire)?;
    key.verify_strict(&canonical_bytes, &Signature::from_bytes(&sig))
        .map_err(|_| FactError::Signature)?;
    if wire["installationRef"].as_str() != Some(&source.installation_ref)
        || wire["environment"].as_str() != Some(&source.environment)
        || wire["sellerRef"].as_str() != Some(&source.seller_ref)
    {
        return Err(FactError::Untrusted);
    }
    if let Some(version) = wire["schema"]
        .as_str()
        .and_then(|s| s.strip_prefix("billium.accounting.fact.v"))
        && version != "1"
        && !version.is_empty()
        && !version.starts_with('0')
        && version.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(FactError::UnsupportedVersion(
            super::domain::UnsupportedVersion {
                org_id: source.org_id.clone(),
                canonical_bytes,
            },
        ));
    }
    schema
        .validate(&wire)
        .map_err(|e| FactError::Contract(format!("{} at {}", e.schema_path, e.instance_path)))?;
    let details = FactDetails::deserialize(&wire)?;
    // Billium's UTC profile excludes leap seconds, even at a valid RFC 3339 boundary.
    if details.occurred_at.get(17..19) == Some("60") {
        return Err(FactError::Contract("invalid occurredAt second".into()));
    }
    details.check()?;
    Ok(Envelope {
        wire,
        details,
        canonical_bytes,
    })
}
