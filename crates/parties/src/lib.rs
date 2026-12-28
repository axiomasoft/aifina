//! Parties metadata services (thin product facade over [`erp_sdk_parties`]).
#![forbid(unsafe_code)]

pub use erp_sdk_parties::application;

/// Product catalog bindings alongside the shared command adapter.
pub mod adapters {
    use crate::domain::Party;
    pub use erp_sdk_parties::adapters::*;
    use std::borrow::Cow;

    /// The installed catalogs require a different surrogate from the SDK.
    /// Never copy a person's supplied display name into the ledger.
    pub fn catalog_name(party: &Party) -> Result<Cow<'_, str>, aifina_core::ProblemDetails> {
        if party.kind == "person" {
            party.validate()?;
            Ok(Cow::Owned(format!("Физлицо #{}", party.id)))
        } else {
            Ok(Cow::Borrowed(&party.name))
        }
    }
}

pub mod domain;
pub mod ports;
