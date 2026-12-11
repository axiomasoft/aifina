//! Prefixed Crockford Base32 ULID identifiers (`^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use thiserror::Error;

mod monotonic_generator;
mod secret_token;
mod typed_ids;

pub use secret_token::{SECRET_TOKEN_BYTES, SecretToken, SecretTokenError};
pub use typed_ids::{
    AccountId, ActorId, AssetId, CommandReceiptId, CustomRecordId, DecisionRefId, DeviceId,
    DocumentId, ExtensionId, JournalEntryId, OrgId, PartyId, PaymentId, SessionId, StockId, TaxId,
    TenantId, accounting, platform,
};

#[doc(hidden)]
pub use serde as __serde;

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Errors returned when constructing or parsing a [`PrefixedUlid`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UlidError {
    /// The OS could not seed a globally unique identifier.
    #[error("OS entropy unavailable for ULID generation")]
    EntropyUnavailable,

    /// Invalid prefix format (must be 3-4 lowercase ASCII letters).
    #[error("invalid ULID prefix `{0}`: must be 3..=4 lowercase ASCII letters")]
    InvalidPrefix(String),

    /// Prefix did not match expected strongly-typed domain prefix.
    #[error("unexpected ULID prefix: expected `{expected}_`, got `{actual}`")]
    PrefixMismatch {
        /// Expected prefix without underscore.
        expected: &'static str,
        /// Actual raw identifier string.
        actual: String,
    },

    /// ULID suffix failed Crockford Base32 validation.
    #[error("invalid Crockford Base32 ULID suffix in `{0}`")]
    InvalidUlidBody(String),
}

/// Compile-time capable prefix check, used to reject bad typed-ID prefixes at build time.
#[must_use]
pub const fn is_valid_prefix(prefix: &str) -> bool {
    let bytes = prefix.as_bytes();
    if bytes.len() < 3 || bytes.len() > 4 {
        return false;
    }
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_lowercase() {
            return false;
        }
        i += 1;
    }
    true
}

fn is_valid_ulid_body(body: &str) -> bool {
    let bytes = body.as_bytes();
    if bytes.len() != 26 {
        return false;
    }
    if !(b'0'..=b'7').contains(&bytes[0]) {
        return false;
    }
    bytes.iter().all(|b| CROCKFORD.contains(b))
}

fn encode_ulid_body(timestamp_ms: u64, rand_hi: u16, rand_lo: u64) -> String {
    let mut out = [0u8; 26];
    let ts = timestamp_ms & 0x0000_FFFF_FFFF_FFFF;
    // 48-bit timestamp -> 10 base32 chars (50 bits, top 2 bits zero -> first char 0..=7).
    for (i, slot) in out.iter_mut().enumerate().take(10) {
        let shift = (9 - i) * 5;
        let idx = ((ts >> shift) & 0x1F) as usize;
        *slot = CROCKFORD[idx];
    }
    // 80-bit random -> 16 base32 chars (top 16 bits from rand_hi, low 64 bits from rand_lo).
    let r80: u128 = (u128::from(rand_hi) << 64) | u128::from(rand_lo);
    for (i, slot) in out[10..].iter_mut().enumerate() {
        let shift = (15 - i) * 5;
        let idx = ((r80 >> shift) & 0x1F) as usize;
        *slot = CROCKFORD[idx];
    }
    // Every byte comes from the ASCII `CROCKFORD` alphabet.
    out.iter().map(|&b| char::from(b)).collect()
}

/// Monotonically sortable prefixed ULID (`org_01J...`, `doc_01J...`, `cmd_01J...`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PrefixedUlid(String);

impl PrefixedUlid {
    /// Parses and validates an arbitrary prefixed ULID string.
    pub fn parse(raw: &str) -> Result<Self, UlidError> {
        let Some((prefix, body)) = raw.split_once('_') else {
            return Err(UlidError::InvalidPrefix(raw.to_owned()));
        };
        if !is_valid_prefix(prefix) {
            return Err(UlidError::InvalidPrefix(prefix.to_owned()));
        }
        if !is_valid_ulid_body(body) {
            return Err(UlidError::InvalidUlidBody(raw.to_owned()));
        }
        Ok(Self(raw.to_owned()))
    }

    /// Parses and validates a prefixed ULID asserting the exact expected prefix.
    pub fn parse_with_prefix(expected_prefix: &'static str, raw: &str) -> Result<Self, UlidError> {
        let parsed = Self::parse(raw)?;
        if parsed.prefix() != expected_prefix {
            return Err(UlidError::PrefixMismatch {
                expected: expected_prefix,
                actual: raw.to_owned(),
            });
        }
        Ok(parsed)
    }

    /// Generates a fresh strictly-monotonic prefixed ULID for the given 3-4 char lowercase prefix.
    ///
    /// Preserves strict bytewise (`COLLATE "C"`) ordering even when many IDs are generated within
    /// the same millisecond or across minor backward clock steps (ULID monotonicity specification).
    pub fn generate(prefix: &str) -> Result<Self, UlidError> {
        if !is_valid_prefix(prefix) {
            return Err(UlidError::InvalidPrefix(prefix.to_owned()));
        }
        Self::generate_valid(prefix)
    }

    /// Generation for a prefix the caller has already validated (typed IDs check theirs at
    /// compile time). OS entropy failures propagate before the state advances.
    #[doc(hidden)]
    #[expect(
        clippy::expect_used,
        reason = "typed generate cannot report entropy failure; issuing a duplicate financial ID is unsafe"
    )]
    #[must_use]
    pub fn __generate_typed(prefix: &str) -> Self {
        Self::generate_valid(prefix).expect("OS entropy required for a typed ULID")
    }

    /// Deterministic construction for a compile-time-validated prefix (used by `define_typed_id!`).
    #[doc(hidden)]
    #[must_use]
    pub fn __from_valid_parts(prefix: &str, timestamp_ms: u64, rand_hi: u16, rand_lo: u64) -> Self {
        debug_assert!(is_valid_prefix(prefix));
        Self::from_valid_parts(prefix, timestamp_ms, rand_hi, rand_lo)
    }

    fn generate_valid(prefix: &str) -> Result<Self, UlidError> {
        debug_assert!(is_valid_prefix(prefix));
        let (ts_ms, rand_hi, rand_lo) = monotonic_generator::next_parts()?;
        Ok(Self::from_valid_parts(prefix, ts_ms, rand_hi, rand_lo))
    }

    fn from_valid_parts(prefix: &str, timestamp_ms: u64, rand_hi: u16, rand_lo: u64) -> Self {
        let body = encode_ulid_body(timestamp_ms, rand_hi, rand_lo);
        Self(format!("{prefix}_{body}"))
    }

    /// Constructs a deterministic prefixed ULID from explicit timestamp and entropy (for tests/VOPR).
    pub fn from_parts(
        prefix: &str,
        timestamp_ms: u64,
        rand_hi: u16,
        rand_lo: u64,
    ) -> Result<Self, UlidError> {
        if !is_valid_prefix(prefix) {
            return Err(UlidError::InvalidPrefix(prefix.to_owned()));
        }
        Ok(Self::from_valid_parts(
            prefix,
            timestamp_ms,
            rand_hi,
            rand_lo,
        ))
    }

    /// Returns the prefix before `_` (e.g. `"org"`).
    #[must_use]
    pub fn prefix(&self) -> &str {
        self.0.split_once('_').map_or("", |(p, _)| p)
    }

    /// Returns the 26-char Crockford Base32 body after `_`.
    #[must_use]
    pub fn ulid_body(&self) -> &str {
        self.0.split_once('_').map_or("", |(_, b)| b)
    }

    /// Returns the full string representation (`prefix_ulid`).
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PrefixedUlid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for PrefixedUlid {
    type Err = UlidError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for PrefixedUlid {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for PrefixedUlid {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::parse(&s).map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_ulids_are_strictly_monotonic_within_same_millisecond() {
        let mut prev = CommandReceiptId::generate();
        for _ in 0..10_000 {
            let next = CommandReceiptId::generate();
            assert!(
                next > prev,
                "generated ULIDs must be strictly increasing: prev={prev} next={next}"
            );
            assert!(
                next.as_str() > prev.as_str(),
                "bytewise COLLATE C ordering must be strictly increasing: prev={prev} next={next}"
            );
            prev = next;
        }
    }

    #[test]
    fn typed_ids_always_carry_their_prefix_and_never_a_placeholder_body() {
        let id = OrgId::generate();
        assert!(id.as_str().starts_with("org_"));
        assert_ne!(id.as_prefixed().ulid_body(), "00000000000000000000000000");
        assert_eq!(OrgId::parse(id.as_str()).as_ref(), Ok(&id));
        let det = OrgId::from_parts(1_700_000_000_000, 0, 7);
        assert_eq!(OrgId::parse(det.as_str()).as_ref(), Ok(&det));
        assert!(PrefixedUlid::generate("Org").is_err());
        assert!(PrefixedUlid::generate("toolong").is_err());
    }

    #[test]
    fn typed_id_json_checks_the_expected_prefix() -> Result<(), serde_json::Error> {
        let org = OrgId::from_parts(0, 0, 1);
        let json = r#""org_00000000000000000000000001""#;
        assert_eq!(serde_json::to_string(&org)?, json);
        assert_eq!(serde_json::from_str::<OrgId>(json)?, org);
        assert!(serde_json::from_str::<PartyId>(json).is_err());
        Ok(())
    }
}
