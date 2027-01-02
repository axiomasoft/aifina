pub(super) mod close;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use aifina_core::{OrgId, canonicalize_jcs_bytes, scan_json_strict};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, VerifyingKey};
use jsonschema::{Draft, Validator};
use serde::Deserialize;
use serde_json::Value;

use super::domain::{FactDetails, FactError};

const SCHEMA: &str =
    include_str!("../../../../plan/examples/schemas/finbridge-accounting-fact.v1.schema.json");

/// Trust configuration selected by the caller before opening an envelope.
#[derive(Debug, Clone)]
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

// Only fixed, trusted prefixes enter the cache. The validator carries no keys,
// source binding, signed data or replay state.
pub(super) fn schema(prefix: &str) -> Result<Arc<Validator>, FactError> {
    static STANDARD: OnceLock<Arc<Validator>> = OnceLock::new();
    static BILLING: OnceLock<Arc<Validator>> = OnceLock::new();
    let slot = match prefix {
        super::profile::FACT_SCHEMA_PREFIX => &STANDARD,
        super::billium::FACT_SCHEMA_PREFIX => &BILLING,
        _ => return compile_schema(prefix).map(Arc::new),
    };
    if let Some(compiled) = slot.get() {
        return Ok(Arc::clone(compiled));
    }
    let compiled = Arc::new(compile_schema(prefix)?);
    Ok(Arc::clone(slot.get_or_init(|| compiled)))
}

fn compile_schema(prefix: &str) -> Result<Validator, FactError> {
    let mut definition: Value = serde_json::from_str(SCHEMA)?;
    definition["properties"]["schema"]["const"] = format!("{prefix}1").into();
    if prefix == super::billium::FACT_SCHEMA_PREFIX {
        // The current seller listener uses test/live. Archived feeds also use prod/stage.
        // check_source still binds each signed fact to the exact provisioned environment.
        definition["properties"]["environment"]["enum"] =
            serde_json::json!(["test", "live", "prod", "stage"]);
    }
    definition["properties"]["externalLegalDocId"] =
        definition["properties"]["billiumLegalDocId"].clone();
    Validator::options()
        .with_draft(Draft::Draft202012)
        .should_validate_formats(true)
        .build(&definition)
        .map_err(|e| FactError::SchemaDefinition(e.to_string()))
}

pub(super) struct Envelope {
    pub(super) wire: Value,
    pub(super) details: FactDetails,
    pub(super) canonical_bytes: Vec<u8>,
}

pub(super) fn signed_json(
    source: &TrustedSource,
    raw: &[u8],
    header: &str,
) -> Result<Value, FactError> {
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
    Ok(wire)
}

pub(super) fn check_source(source: &TrustedSource, wire: &Value) -> Result<(), FactError> {
    if wire["installationRef"].as_str() != Some(&source.installation_ref)
        || wire["environment"].as_str() != Some(&source.environment)
        || wire["sellerRef"].as_str() != Some(&source.seller_ref)
    {
        return Err(FactError::Untrusted);
    }
    Ok(())
}

pub(super) fn decode(
    schema: &Validator,
    prefix: &str,
    source: &TrustedSource,
    wire: Value,
    delivery: bool,
) -> Result<Envelope, FactError> {
    check_source(source, &wire)?;
    let canonical_bytes = canonicalize_jcs_bytes(&wire)?;
    let future_revision = delivery
        && wire["schema"].as_str().and_then(|s| s.strip_prefix(prefix)) == Some("1")
        && wire["specRevision"].as_str().is_some_and(|s| {
            s.len() == 7
                && s > "2027-01"
                && s.as_bytes()[..4].iter().all(u8::is_ascii_digit)
                && s.as_bytes()[4] == b'-'
                && matches!(
                    s.get(5..),
                    Some(
                        "01" | "02"
                            | "03"
                            | "04"
                            | "05"
                            | "06"
                            | "07"
                            | "08"
                            | "09"
                            | "10"
                            | "11"
                            | "12"
                    )
                )
        });
    if future_revision
        || wire["schema"]
            .as_str()
            .and_then(|s| s.strip_prefix(prefix))
            .is_some_and(|version| {
                version != "1"
                    && !version.is_empty()
                    && !version.starts_with('0')
                    && version.bytes().all(|b| b.is_ascii_digit())
            })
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
