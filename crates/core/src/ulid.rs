//! Prefixed Crockford Base32 ULID identifiers: re-exports universal platform IDs from
//! [`erp_sdk_core::ulid`] and adds AiFina-only accounting domain identifiers.

pub use erp_sdk_core::ulid::{
    ActorId, CommandReceiptId, CustomRecordId, DecisionRefId, DeviceId, DocumentId, ExtensionId,
    OrgId, PartyId, PaymentId, PrefixedUlid, SECRET_TOKEN_BYTES, SecretToken, SecretTokenError,
    SessionId, StockId, TenantId, UlidError, is_valid_prefix, platform,
};

#[doc(hidden)]
pub use erp_sdk_core::ulid::__serde;

/// Generate a text key for persistence or return a retryable error before writing anything.
pub fn generate_id(prefix: &'static str) -> Result<String, crate::ProblemDetails> {
    PrefixedUlid::generate(prefix)
        .map(|id| id.to_string())
        .map_err(|_| {
            crate::problem_from_code(
                "aifina.infra.upstream_unavailable",
                "Could not allocate a unique identifier",
            )
            .with_status(503)
        })
}

/// Accounting, tax, treasury, and fixed-asset domain identifiers (AiFina-only).
pub mod accounting {
    erp_sdk_core::define_typed_id!(
        /// Chart-of-accounts account identifier (`acc_...`).
        AccountId,
        "acc"
    );
    erp_sdk_core::define_typed_id!(
        /// Fixed asset / intangible / lease identifier (`ast_...`).
        AssetId,
        "ast"
    );
    erp_sdk_core::define_typed_id!(
        /// General Ledger journal entry identifier (`jrn_...`).
        JournalEntryId,
        "jrn"
    );
    erp_sdk_core::define_typed_id!(
        /// Tax event / rule / filing unit identifier (`tax_...`).
        TaxId,
        "tax"
    );
}

pub use accounting::{AccountId, AssetId, JournalEntryId, TaxId};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_text_keys_are_unique_or_fail_without_a_placeholder()
    -> Result<(), crate::ProblemDetails> {
        let first = generate_id("aud")?;
        let second = generate_id("aud")?;
        assert!(PrefixedUlid::parse_with_prefix("aud", &first).is_ok());
        assert!(first < second);
        let error = generate_id("invalid-prefix").expect_err("invalid prefix must fail");
        assert_eq!(error.status, 503);
        assert!(error.retryable);
        Ok(())
    }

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
