//! Seller-scoped request frames and durable acknowledgement evidence.
use super::{FactError, FinBridgeProducerProfile, SubscriptionSource, adapters, billium};
use aifina_core::{canonicalize_jcs_bytes, jcs_sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Signature context for single-seller HTTP requests.
pub const REQUEST_SCHEMA: &str = "billium.http.request.v1";
/// Unique per-attempt transport nonce.
pub const NONCE_HEADER: &str = "x-billium-nonce";
/// Transport signature expiration.
pub const EXPIRES_HEADER: &str = "x-billium-expires-at";
/// Schema of an authenticated attempt lookup, separate from the direct receipt.
pub const ACK_OUTCOME_SCHEMA: &str = "billium.accounting.ack_outcome.v1";
/// Header carrying the signed archive manifest.
pub const MANIFEST_HEADER: &str = "x-billium-manifest";

/// Producer-side permission. This is independent of the local database writer's lease.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AckOwner {
    owner_ref: String,
    generation: String,
}

impl AckOwner {
    /// Validate the operator-issued owner and positive decimal generation.
    pub fn new(owner_ref: &str, generation: &str) -> Result<Self, FactError> {
        if owner_ref.trim() != owner_ref
            || owner_ref.is_empty()
            || owner_ref.len() > 200
            || owner_ref.chars().any(char::is_control)
            || billium::parse_canonical_nonneg_i64(generation).is_none_or(|n| n == 0)
        {
            return Err(FactError::Contract(
                "invalid ACK owner or generation".into(),
            ));
        }
        Ok(Self {
            owner_ref: owner_ref.into(),
            generation: generation.into(),
        })
    }
}

impl FinBridgeProducerProfile {
    /// The seller contract never accepts ownerless acknowledgements.
    pub fn owned_ack(&self) -> bool {
        self.fact_schema_prefix == billium::FACT_SCHEMA_PREFIX
    }

    /// Bind one operator-issued remote owner. Reject mixed schema versions.
    pub fn with_ack_owner(mut self, owner: AckOwner) -> Result<Self, FactError> {
        self.ack_owner = Some(owner);
        self.validate_delivery()?;
        Ok(self)
    }

    /// Validate online configuration before opening a worker.
    pub fn validate_delivery(&self) -> Result<(), FactError> {
        let mut expected = billium::profile();
        let seller = self.connector_key == expected.connector_key
            || [
                &self.request_schema,
                &self.ack_schema,
                &self.ack_receipt_schema,
                &self.fact_schema_prefix,
                &self.wakeup_schema,
                &self.page_schema,
                &self.archive_schema,
                &self.recon_schema,
            ]
            .iter()
            .any(|name| name.starts_with("billium."));
        if seller {
            let owner = self.ack_owner.as_ref().ok_or(FactError::Untrusted)?;
            expected.ack_owner = Some(AckOwner::new(&owner.owner_ref, &owner.generation)?);
            // Connector labels and the local identity namespace are host settings.
            expected.connector_key.clone_from(&self.connector_key);
            expected.external_system.clone_from(&self.external_system);
            if self != &expected {
                return Err(FactError::Contract("inconsistent seller protocol".into()));
            }
        } else if self.ack_owner.is_some() {
            return Err(FactError::Untrusted);
        }
        Ok(())
    }
}

/// Fresh transport parameters retained with a checkpoint to verify its exact GET later.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestProof {
    nonce: String,
    expires_at: String,
}

impl RequestProof {
    /// Nonce and expiration are supplied by the outbound transport, once per attempt.
    pub fn new(nonce: String, expires_at: String) -> Self {
        Self { nonce, expires_at }
    }

    /// Materialize the security headers from the same values used in the signature.
    pub fn headers(&self) -> BTreeMap<String, String> {
        [
            (NONCE_HEADER.into(), self.nonce.clone()),
            (EXPIRES_HEADER.into(), self.expires_at.clone()),
        ]
        .into()
    }

    /// Build the exact signed frame. GET context and POST body are hashed as JCS.
    pub fn frame(
        &self,
        source: &SubscriptionSource,
        method: &str,
        target: &str,
        wire: &BTreeMap<&str, &str>,
    ) -> Result<Vec<u8>, FactError> {
        Ok(canonicalize_jcs_bytes(&json!({
            "schema":REQUEST_SCHEMA,
            "tenantRef":source.tenant_ref,
            "installationRef":source.source.installation_ref,
            "sellerRef":source.source.seller_ref,
            "environment":source.source.environment,
            "method":method, "target":target,
            "idempotencyKey":wire.get("attemptRef"),
            "requestSha256":format!("sha256:{}",jcs_sha256_hex(wire)?),
            "expiresAt":self.expires_at,"nonce":self.nonce,
        }))?)
    }
}

impl SubscriptionSource {
    /// Derive the same attempt from a durable prefix after a lost response or restart.
    pub fn ack_attempt(&self, cursor: i64) -> Result<String, FactError> {
        let owner = self
            .profile
            .ack_owner
            .as_ref()
            .ok_or(FactError::Untrusted)?;
        if cursor <= 0 {
            return Err(FactError::Contract("invalid ACK cursor".into()));
        }
        Ok(format!(
            "ack-{}",
            jcs_sha256_hex(&(
                self.ack_envelope(),
                &owner.owner_ref,
                &owner.generation,
                cursor.to_string()
            ))?
        ))
    }

    /// Bind the owner and attempted cursor to one exact request body.
    pub fn ack_request<'a>(
        &'a self,
        cursor: &'a str,
        attempt: Option<&'a str>,
    ) -> Result<BTreeMap<&'static str, &'a str>, FactError> {
        let mut wire = self.ack_envelope();
        wire.insert("ackedCursorSeq", cursor);
        if self.profile.owned_ack() {
            let owner = self
                .profile
                .ack_owner
                .as_ref()
                .ok_or(FactError::Untrusted)?;
            wire.insert("ownerRef", &owner.owner_ref);
            wire.insert("generation", &owner.generation);
            wire.insert("attemptRef", attempt.ok_or(FactError::Untrusted)?);
        }
        Ok(wire)
    }
}

/// Authenticated position of the requested ACK attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AckReceiptOutcome {
    /// Producer confirmed the exact requested position.
    Confirmed {
        /// Accepted cursor.
        acked_cursor: i64,
    },
    /// A higher watermark is not permission to skip unprocessed facts.
    ReconciliationRequired {
        /// Producer position.
        acked_cursor: i64,
    },
    /// An authenticated active owner may repeat the exact same request.
    NotRecorded,
}

fn positive_cursor(v: &Value) -> Result<i64, FactError> {
    v.as_str()
        .and_then(billium::parse_canonical_nonneg_i64)
        .filter(|n| *n > 0)
        .ok_or_else(|| FactError::Contract("invalid ACK cursor".into()))
}

/// Verify a signed GET result, including current admission for any retry.
pub fn verify_ack_lookup(
    source: &SubscriptionSource,
    requested_cursor: i64,
    raw: &[u8],
    signature: &str,
) -> Result<AckReceiptOutcome, FactError> {
    verify_evidence(source, requested_cursor, raw, signature, true)
}

/// Verify a direct receipt or an outcome recovered by the same attempt reference.
pub fn verify_ack_receipt(
    source: &SubscriptionSource,
    requested_cursor: i64,
    raw: &[u8],
    signature: &str,
) -> Result<AckReceiptOutcome, FactError> {
    verify_evidence(source, requested_cursor, raw, signature, false)
}

fn verify_evidence(
    source: &SubscriptionSource,
    requested_cursor: i64,
    raw: &[u8],
    signature: &str,
    lookup_only: bool,
) -> Result<AckReceiptOutcome, FactError> {
    let owner = source
        .profile
        .ack_owner
        .as_ref()
        .ok_or(FactError::Untrusted)?;
    let attempt = source.ack_attempt(requested_cursor)?;
    let wire = adapters::signed_json(&source.source, raw, signature)?;
    if canonicalize_jcs_bytes(&wire)? != raw
        || !source.matches_scope(&wire)
        || wire.as_object().is_none_or(|o| o.len() != 11)
        || wire["attemptRef"] != attempt
    {
        return Err(FactError::Untrusted);
    }
    let is_lookup = wire["schema"] == ACK_OUTCOME_SCHEMA;
    let receipt = if is_lookup {
        let admission = &wire["admission"];
        if admission.as_object().is_none_or(|o| o.len() != 5)
            || admission["state"] != "active"
            || admission["lastOperationRef"]
                .as_str()
                .is_none_or(|s| s.is_empty() || s.len() > 200)
            || admission.get("previousOwnerRef").is_none_or(|s| {
                !s.is_null() && s.as_str().is_none_or(|s| s.is_empty() || s.len() > 200)
            })
            || admission["generation"] != owner.generation
            || admission["ownerRef"] != owner.owner_ref
        {
            return Err(FactError::Untrusted);
        }
        if wire["found"] == false && wire.get("outcome") == Some(&Value::Null) {
            let watermark = wire.get("currentThroughSeq").ok_or(FactError::Untrusted)?;
            if !watermark.is_null() && positive_cursor(watermark)? > requested_cursor {
                return Err(FactError::Untrusted);
            }
            return Ok(AckReceiptOutcome::NotRecorded);
        }
        if wire["found"] != true || wire["outcome"].as_object().is_none_or(|o| o.len() != 5) {
            return Err(FactError::Untrusted);
        }
        &wire["outcome"]
    } else if !lookup_only && wire["schema"] == source.profile.ack_receipt_schema {
        &wire
    } else {
        return Err(FactError::Untrusted);
    };
    if receipt["attemptRef"] != attempt
        || receipt["ownerRef"] != owner.owner_ref
        || receipt["generation"] != owner.generation
        || positive_cursor(&receipt["requestedSeq"])? != requested_cursor
    {
        return Err(FactError::Untrusted);
    }
    let acked_cursor = positive_cursor(&receipt["acceptedSeq"])?;
    if acked_cursor < requested_cursor
        || (is_lookup && positive_cursor(&wire["currentThroughSeq"])? != acked_cursor)
    {
        return Err(FactError::Contract(
            "regressed or inconsistent ACK cursor".into(),
        ));
    }
    if acked_cursor > requested_cursor {
        return Ok(AckReceiptOutcome::ReconciliationRequired { acked_cursor });
    }
    Ok(AckReceiptOutcome::Confirmed { acked_cursor })
}
