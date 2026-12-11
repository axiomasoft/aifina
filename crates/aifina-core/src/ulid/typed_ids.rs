//! Domain identifiers with compile-time checked prefixes and validated wire strings.
//!
//! Universal platform identifiers live in [`platform`]; accounting domain identifiers live in
//! [`accounting`]. All identifiers remain re-exported at this module and crate root for
//! zero-breakage compatibility.

/// Defines a strongly-typed prefixed ULID newtype with compile-time prefix validation,
/// `Display`, `FromStr`, `From<T> for PrefixedUlid`, and strict prefix-checked `serde` support.
///
/// # Example
/// ```
/// aifina_core::define_typed_id!(
///     /// Example custom identifier (`cus_...`).
///     ExampleCustomId,
///     "cus"
/// );
/// let id = ExampleCustomId::generate();
/// assert!(id.as_str().starts_with("cus_"));
/// ```
#[macro_export]
macro_rules! define_typed_id {
    ($(#[$meta:meta])* $name:ident, $prefix:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name($crate::ulid::PrefixedUlid);

        // A malformed literal prefix fails the build instead of yielding placeholder IDs.
        const _: () = assert!(
            $crate::ulid::is_valid_prefix($prefix),
            "invalid typed ID prefix"
        );

        impl $name {
            /// Canonical prefix for this identifier type.
            pub const PREFIX: &'static str = $prefix;

            /// Parses and validates a string with the required prefix.
            pub fn parse(raw: &str) -> ::core::result::Result<Self, $crate::ulid::UlidError> {
                $crate::ulid::PrefixedUlid::parse_with_prefix(Self::PREFIX, raw).map(Self)
            }

            /// Generates a new monotonic identifier with this type's prefix.
            ///
            /// # Panics
            /// If the OS cannot supply entropy for a fresh timestamp.
            #[must_use]
            pub fn generate() -> Self {
                Self($crate::ulid::PrefixedUlid::__generate_typed(Self::PREFIX))
            }

            /// Constructs a deterministic identifier from explicit parts.
            #[must_use]
            pub fn from_parts(timestamp_ms: u64, rand_hi: u16, rand_lo: u64) -> Self {
                Self($crate::ulid::PrefixedUlid::__from_valid_parts(
                    Self::PREFIX,
                    timestamp_ms,
                    rand_hi,
                    rand_lo,
                ))
            }

            /// Returns the underlying [`PrefixedUlid`]($crate::ulid::PrefixedUlid).
            #[must_use]
            pub const fn as_prefixed(&self) -> &$crate::ulid::PrefixedUlid {
                &self.0
            }

            /// Returns the raw string representation.
            #[must_use]
            pub fn as_str(&self) -> &str {
                self.0.as_str()
            }
        }

        impl ::core::fmt::Display for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl ::core::str::FromStr for $name {
            type Err = $crate::ulid::UlidError;

            fn from_str(s: &str) -> ::core::result::Result<Self, Self::Err> {
                Self::parse(s)
            }
        }

        impl ::core::convert::From<$name> for $crate::ulid::PrefixedUlid {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl $crate::ulid::__serde::Serialize for $name {
            fn serialize<S: $crate::ulid::__serde::Serializer>(
                &self,
                serializer: S,
            ) -> ::core::result::Result<S::Ok, S::Error> {
                self.0.serialize(serializer)
            }
        }

        impl<'de> $crate::ulid::__serde::Deserialize<'de> for $name {
            fn deserialize<D: $crate::ulid::__serde::Deserializer<'de>>(
                deserializer: D,
            ) -> ::core::result::Result<Self, D::Error> {
                let s = <::std::string::String as $crate::ulid::__serde::Deserialize>::deserialize(
                    deserializer,
                )?;
                Self::parse(&s).map_err($crate::ulid::__serde::de::Error::custom)
            }
        }
    };
}

/// Universal platform domain identifiers (domain-agnostic ERP SDK Layer 0).
pub mod platform {
    define_typed_id!(
        /// Control-plane tenant identifier (`ten_...`).
        TenantId,
        "ten"
    );
    define_typed_id!(
        /// Organization / legal entity identifier (`org_...`).
        OrgId,
        "org"
    );
    define_typed_id!(
        /// Business partner / counterparty / employee identifier (`pty_...`).
        PartyId,
        "pty"
    );
    define_typed_id!(
        /// Authenticated user / actor identifier (`usr_...`).
        ActorId,
        "usr"
    );
    define_typed_id!(
        /// Primary document identifier (`doc_...`).
        DocumentId,
        "doc"
    );
    define_typed_id!(
        /// Inventory item / warehouse / lot identifier (`stk_...`).
        StockId,
        "stk"
    );
    define_typed_id!(
        /// Command receipt / idempotency / request correlation identifier (`cmd_...`).
        CommandReceiptId,
        "cmd"
    );
    define_typed_id!(
        /// Studio custom record identifier (`cst_...`).
        CustomRecordId,
        "cst"
    );
    define_typed_id!(
        /// Plugin / extension / app identifier (`ext_...`).
        ExtensionId,
        "ext"
    );
    define_typed_id!(
        /// Active authenticated session identifier (`ses_...`).
        SessionId,
        "ses"
    );
    define_typed_id!(
        /// Authorization PDP decision reference identifier (`dec_...`).
        DecisionRefId,
        "dec"
    );
    define_typed_id!(
        /// Enrolled client / sync device identifier (`dev_...`).
        DeviceId,
        "dev"
    );
}

/// Accounting, tax, treasury, and fixed-asset domain identifiers.
pub mod accounting {
    define_typed_id!(
        /// Chart-of-accounts account identifier (`acc_...`).
        AccountId,
        "acc"
    );
    define_typed_id!(
        /// Fixed asset / intangible / lease identifier (`ast_...`).
        AssetId,
        "ast"
    );
    define_typed_id!(
        /// General Ledger journal entry identifier (`jrn_...`).
        JournalEntryId,
        "jrn"
    );
    define_typed_id!(
        /// Treasury / bank operation / payment order identifier (`pay_...`).
        PaymentId,
        "pay"
    );
    define_typed_id!(
        /// Tax event / rule / filing unit identifier (`tax_...`).
        TaxId,
        "tax"
    );
}

pub use accounting::{AccountId, AssetId, JournalEntryId, PaymentId, TaxId};
pub use platform::{
    ActorId, CommandReceiptId, CustomRecordId, DecisionRefId, DeviceId, DocumentId, ExtensionId,
    OrgId, PartyId, SessionId, StockId, TenantId,
};

#[cfg(test)]
mod tests {
    use super::*;

    define_typed_id!(
        /// Local macro smoke test identifier.
        CustomSmokeId,
        "smk"
    );

    #[test]
    fn device_id_and_exported_macro_round_trip() -> Result<(), crate::ulid::UlidError> {
        let dev = DeviceId::generate();
        assert!(dev.as_str().starts_with("dev_"));
        assert_eq!(DeviceId::parse(dev.as_str())?, dev);
        assert!(OrgId::parse(dev.as_str()).is_err());

        let custom = CustomSmokeId::from_parts(1_700_000_000_000, 1, 42);
        assert!(custom.as_str().starts_with("smk_"));
        assert_eq!(CustomSmokeId::parse(custom.as_str())?, custom);
        Ok(())
    }
}
