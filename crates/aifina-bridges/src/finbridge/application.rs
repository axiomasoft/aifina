mod checkpoint;
pub use checkpoint::{CheckpointRoute, SignedCheckpoint};
mod admission;
pub use admission::{
    AdmittedDelivery, CollectionMember, DeliveryRecord, SignedCollection, SignedDelivery,
    SubscriptionSource, cursor_wire,
};
mod posting;
pub use posting::{ProjectionDecision, QuarantineReason, project, project_envelope};

use aifina_core::{WireMoney, canonicalize_jcs_string, jcs_sha256_hex};
use jsonschema::Validator;
use serde_json::{Value, json};
use std::sync::Arc;

use super::{
    adapters::{self, TrustedSource},
    domain::{FactError, ValidatedFact},
};

/// Offline validator for the provisioned FinBridge fact schema.
pub struct FactValidator {
    schema: Arc<Validator>,
    profile: super::FinBridgeProducerProfile,
}

impl FactValidator {
    /// Use the built-in Draft 2020-12 contract.
    pub fn new() -> Result<Self, FactError> {
        Self::for_profile(&super::FinBridgeProducerProfile::generic())
    }
    /// Bind a provisioned producer to its versioned fact contract.
    pub fn for_profile(profile: &super::FinBridgeProducerProfile) -> Result<Self, FactError> {
        Ok(Self {
            profile: profile.clone(),
            schema: adapters::schema(&profile.fact_schema_prefix)?,
        })
    }

    /// Authenticate and validate one envelope against the expected source.
    pub fn validate(
        &self,
        source: &TrustedSource,
        raw: &[u8],
        signature: &str,
    ) -> Result<ValidatedFact, FactError> {
        let fact = self.decode(source, raw, signature)?;
        if fact.details().missing_original() {
            return Err(FactError::Contract(
                "originalFactRef required for a linked fact".into(),
            ));
        }
        Ok(fact)
    }

    fn decode(
        &self,
        source: &TrustedSource,
        raw: &[u8],
        signature: &str,
    ) -> Result<ValidatedFact, FactError> {
        let wire = adapters::signed_json(source, raw, signature)?;
        self.decode_authenticated(source, wire, false)
    }

    fn decode_authenticated(
        &self,
        source: &TrustedSource,
        wire: Value,
        delivery: bool,
    ) -> Result<ValidatedFact, FactError> {
        let adapters::Envelope {
            mut wire,
            details,
            canonical_bytes,
        } = adapters::decode(
            &self.schema,
            &self.profile.fact_schema_prefix,
            source,
            wire,
            delivery,
        )?;
        let object = wire
            .as_object_mut()
            .ok_or_else(|| FactError::Contract("expected an envelope object".into()))?;
        object.remove("digest");
        if hash(&wire)? != details.digest {
            return Err(FactError::Digest);
        }
        let identity = select(
            &wire,
            &[
                "aggregateRef",
                "environment",
                "factType",
                "installationRef",
                "revision",
                "sellerRef",
            ],
        );
        if hash(&identity)? != details.source_fact_ref {
            return Err(FactError::Identity);
        }
        let economic_content_sha256 = economic_digest(
            identity,
            &wire,
            details.money,
            &self.profile.legal_doc_digest_field,
            &details.external_legal_doc_id,
        )?;
        Ok(ValidatedFact {
            external_system: self.profile.external_system.clone(),
            org_id: source.org_id.clone(),
            details,
            canonical_bytes,
            economic_content_sha256,
        })
    }
}

fn hash(value: &Value) -> Result<String, FactError> {
    Ok(format!("sha256:{}", jcs_sha256_hex(value)?))
}

// A missing optional scalar is JSON null in the donor projection.
fn select(source: &Value, fields: &[&str]) -> Value {
    Value::Object(
        fields
            .iter()
            .map(|&field| (field.to_owned(), source[field].clone()))
            .collect(),
    )
}

fn economic_digest(
    mut projection: Value,
    wire: &Value,
    money: WireMoney,
    document_field: &str,
    document: &Option<String>,
) -> Result<String, FactError> {
    projection[document_field] = json!(document);
    for field in [
        "buyerPartyRef",
        "contractRef",
        "originalFactRef",
        "economicDate",
        "settlementChannel",
        "revenueRecognitionPolicy",
        "servicePeriod",
    ] {
        projection[field] = wire[field].clone();
    }
    projection["taxContext"] = select(
        &wire["taxContext"],
        &["taxabilityClass", "priceIncludesVat"],
    );
    projection["money"] = json!({"currency":money.currency,"minorUnits":money.minor.to_string()});
    for field in ["advancePaymentRefs", "settledAdvanceRefs"] {
        let mut keyed = Vec::new();
        for item in wire[field].as_array().into_iter().flatten() {
            let item = if field == "settledAdvanceRefs" {
                select(
                    item,
                    &["docNo", "docDate", "settledGrossMinor", "sourceFactRef"],
                )
            } else {
                item.clone()
            };
            let key: Vec<u16> = canonicalize_jcs_string(&item)?.encode_utf16().collect();
            keyed.push((key, item));
        }
        keyed.sort_by(|a, b| a.0.cmp(&b.0));
        projection[field] = Value::Array(keyed.into_iter().map(|(_, item)| item).collect());
    }
    hash(&projection)
}

#[test]
fn built_in_schemas_are_shared_without_retaining_custom_profiles() -> Result<(), FactError> {
    let generic = FactValidator::new()?;
    assert!(Arc::ptr_eq(&generic.schema, &FactValidator::new()?.schema));
    let mut profile = super::billium::profile();
    let provisioned = FactValidator::for_profile(&profile)?;
    assert!(!Arc::ptr_eq(&generic.schema, &provisioned.schema));
    assert!(Arc::ptr_eq(
        &provisioned.schema,
        &FactValidator::for_profile(&profile)?.schema
    ));
    profile.fact_schema_prefix = "custom.accounting.fact.v".into();
    let first = FactValidator::for_profile(&profile)?;
    let next = FactValidator::for_profile(&profile)?;
    assert!(!Arc::ptr_eq(&first.schema, &next.schema));
    Ok(())
}
