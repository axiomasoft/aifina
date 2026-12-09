//! Business partner identities and privacy-preserving ledger names.
use aifina_core::{PartyId, PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};
/// Immutable business partner identity.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Party {
    /// Stable partner ID.
    pub id: PartyId,
    /// Catalog discriminator.
    pub kind: String,
    /// Optional active catalog folder.
    pub parent_id: Option<PartyId>,
    /// Optional opaque deduplication fingerprint.
    pub dedup_fingerprint: Option<String>,
    /// Public display label.
    pub name: String,
    /// Opaque PII vault reference.
    pub pii_subject_id: Option<PrefixedUlid>,
}
impl Party {
    /// Enforce ledger-safe public attributes.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        if !matches!(
            self.kind.as_str(),
            "org" | "sole_proprietor" | "person" | "tax_authority" | "foreign_org" | "folder"
        ) || self.name.trim().is_empty()
        {
            return Err(invalid("invalid business partner"));
        }
        if self.kind == "person"
            && (self.pii_subject_id.is_none() || self.name != format!("Физлицо #{}", self.id))
        {
            return Err(invalid("INV-PII-ZERO-LEDGER"));
        }
        Ok(())
    }
}
/// Legal attributes are versioned separately from stable identity.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LegalAttributes {
    /// Public, non-personal registered name.
    pub name: String,
    /// Optional branch registration code.
    pub kpp: Option<String>,
    /// Registered business address, when supplied by a legal entity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Tax status code.
    pub tax_status: String,
}
pub(crate) fn invalid(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail)
}

pub mod contracts;

pub mod radar;
