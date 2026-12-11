//! Prefixed Crockford Base32 ULID identifiers: re-exports universal platform IDs from
//! [`axioma_core::ulid`] and adds AiFina-only accounting domain identifiers.

pub use axioma_core::ulid::{
    ActorId, CommandReceiptId, CustomRecordId, DecisionRefId, DeviceId, DocumentId, ExtensionId,
    OrgId, PartyId, PrefixedUlid, SECRET_TOKEN_BYTES, SecretToken, SecretTokenError, SessionId,
    StockId, TenantId, UlidError, is_valid_prefix, platform,
};

#[doc(hidden)]
pub use axioma_core::ulid::__serde;

/// Accounting, tax, treasury, and fixed-asset domain identifiers (AiFina-only).
pub mod accounting {
    axioma_core::define_typed_id!(
        /// Chart-of-accounts account identifier (`acc_...`).
        AccountId,
        "acc"
    );
    axioma_core::define_typed_id!(
        /// Fixed asset / intangible / lease identifier (`ast_...`).
        AssetId,
        "ast"
    );
    axioma_core::define_typed_id!(
        /// General Ledger journal entry identifier (`jrn_...`).
        JournalEntryId,
        "jrn"
    );
    axioma_core::define_typed_id!(
        /// Treasury / bank operation / payment order identifier (`pay_...`).
        PaymentId,
        "pay"
    );
    axioma_core::define_typed_id!(
        /// Tax event / rule / filing unit identifier (`tax_...`).
        TaxId,
        "tax"
    );
}

pub use accounting::{AccountId, AssetId, JournalEntryId, PaymentId, TaxId};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounting_typed_ids_validate_prefixes_and_roundtrip() -> Result<(), UlidError> {
        let acc = AccountId::generate();
        assert!(acc.as_str().starts_with("acc_"));
        assert_eq!(AccountId::parse(acc.as_str())?, acc);
        assert!(OrgId::parse(acc.as_str()).is_err());

        let pay = PaymentId::from_parts(1_700_000_000_000, 0, 9);
        assert!(pay.as_str().starts_with("pay_"));
        assert_eq!(PaymentId::parse(pay.as_str())?, pay);
        Ok(())
    }
}
