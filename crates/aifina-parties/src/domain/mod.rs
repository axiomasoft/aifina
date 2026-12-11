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
/// Longest public display or registered name accepted, in characters.
pub const MAX_NAME_CHARS: usize = 512;
/// Longest registered address accepted, in characters.
pub const MAX_ADDRESS_CHARS: usize = 1024;
/// Longest tax status code accepted, in characters.
pub const MAX_TAX_STATUS_CHARS: usize = 64;
/// Exact length of a branch registration code (KPP).
pub const KPP_CHARS: usize = 9;

impl Party {
    /// Enforce ledger-safe public attributes.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        if !matches!(
            self.kind.as_str(),
            "org" | "sole_proprietor" | "person" | "tax_authority" | "foreign_org" | "folder"
        ) || self.name.trim().is_empty()
            || self.name.chars().count() > MAX_NAME_CHARS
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
impl LegalAttributes {
    /// Bound the free-text legal facts before they are versioned.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        let kpp_ok = self.kpp.as_deref().is_none_or(|kpp| {
            kpp.len() == KPP_CHARS && kpp.bytes().all(|b| b.is_ascii_alphanumeric())
        });
        if self.name.trim().is_empty()
            || self.name.chars().count() > MAX_NAME_CHARS
            || !kpp_ok
            || self
                .address
                .as_deref()
                .is_some_and(|a| a.chars().count() > MAX_ADDRESS_CHARS)
            || self.tax_status.trim().is_empty()
            || self.tax_status.chars().count() > MAX_TAX_STATUS_CHARS
        {
            return Err(invalid("invalid legal attributes"));
        }
        Ok(())
    }
}

pub(crate) fn invalid(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail)
}

pub mod contracts;
pub mod multi_country;
pub mod radar;

pub use multi_country::{
    BankAccountRef, BankAccountScheme, PartyIdentifier, TaxGroupMembership, TaxGroupRole,
    is_valid_iban_iso13616, is_valid_swift_bic, validate_non_overlapping_memberships,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn attrs() -> LegalAttributes {
        LegalAttributes {
            name: "Alpha".to_owned(),
            kpp: Some("770101001".to_owned()),
            address: None,
            tax_status: "STANDARD".to_owned(),
        }
    }

    #[test]
    fn legal_attributes_are_bounded() {
        assert!(attrs().validate().is_ok());
        assert!(
            LegalAttributes {
                kpp: None,
                ..attrs()
            }
            .validate()
            .is_ok()
        );
        let bad = [
            LegalAttributes {
                name: " ".to_owned(),
                ..attrs()
            },
            LegalAttributes {
                name: "я".repeat(MAX_NAME_CHARS + 1),
                ..attrs()
            },
            LegalAttributes {
                kpp: Some("77010100".to_owned()),
                ..attrs()
            },
            LegalAttributes {
                kpp: Some("7701010-1".to_owned()),
                ..attrs()
            },
            LegalAttributes {
                address: Some("x".repeat(MAX_ADDRESS_CHARS + 1)),
                ..attrs()
            },
            LegalAttributes {
                tax_status: String::new(),
                ..attrs()
            },
        ];
        for attributes in bad {
            assert!(attributes.validate().is_err(), "{attributes:?}");
        }
        // The cap counts characters, not bytes.
        assert!(
            LegalAttributes {
                name: "я".repeat(MAX_NAME_CHARS),
                ..attrs()
            }
            .validate()
            .is_ok()
        );
    }
}
