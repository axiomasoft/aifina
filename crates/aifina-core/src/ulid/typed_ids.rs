//! Domain identifiers with compile-time checked prefixes and validated wire strings.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use super::{PrefixedUlid, UlidError, is_valid_prefix};

#[expect(
    clippy::expect_used,
    reason = "typed generate cannot report entropy failure; issuing a duplicate financial ID is unsafe"
)]
fn generate_typed(prefix: &str) -> PrefixedUlid {
    PrefixedUlid::generate_valid(prefix).expect("OS entropy required for a typed ULID")
}

macro_rules! define_typed_id {
    ($(#[$meta:meta])* $name:ident, $prefix:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(PrefixedUlid);

        // A malformed literal prefix fails the build instead of yielding placeholder IDs.
        const _: () = assert!(is_valid_prefix($prefix), "invalid typed ID prefix");

        impl $name {
            /// Canonical prefix for this identifier type.
            pub const PREFIX: &'static str = $prefix;

            /// Parses and validates a string with the required prefix.
            pub fn parse(raw: &str) -> Result<Self, UlidError> {
                PrefixedUlid::parse_with_prefix(Self::PREFIX, raw).map(Self)
            }

            /// Generates a new monotonic identifier with this type's prefix.
            ///
            /// # Panics
            /// If the OS cannot supply entropy for a fresh timestamp.
            #[must_use]
            pub fn generate() -> Self {
                Self(generate_typed(Self::PREFIX))
            }

            /// Constructs a deterministic identifier from explicit parts.
            #[must_use]
            pub fn from_parts(timestamp_ms: u64, rand_hi: u16, rand_lo: u64) -> Self {
                Self(PrefixedUlid::from_valid_parts(
                    Self::PREFIX,
                    timestamp_ms,
                    rand_hi,
                    rand_lo,
                ))
            }

            /// Returns the underlying [`PrefixedUlid`].
            #[must_use]
            pub const fn as_prefixed(&self) -> &PrefixedUlid {
                &self.0
            }

            /// Returns the raw string representation.
            #[must_use]
            pub fn as_str(&self) -> &str {
                self.0.as_str()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = UlidError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::parse(s)
            }
        }

        impl From<$name> for PrefixedUlid {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                self.0.serialize(serializer)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let s = String::deserialize(deserializer)?;
                Self::parse(&s).map_err(de::Error::custom)
            }
        }
    };
}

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
    /// Chart-of-accounts account identifier (`acc_...`).
    AccountId,
    "acc"
);
define_typed_id!(
    /// General Ledger journal entry identifier (`jrn_...`).
    JournalEntryId,
    "jrn"
);
define_typed_id!(
    /// Primary document identifier (`doc_...`).
    DocumentId,
    "doc"
);
define_typed_id!(
    /// Tax event / rule / filing unit identifier (`tax_...`).
    TaxId,
    "tax"
);
define_typed_id!(
    /// Inventory item / warehouse / lot identifier (`stk_...`).
    StockId,
    "stk"
);
define_typed_id!(
    /// Fixed asset / intangible / lease identifier (`ast_...`).
    AssetId,
    "ast"
);
define_typed_id!(
    /// Treasury / bank operation / payment order identifier (`pay_...`).
    PaymentId,
    "pay"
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
