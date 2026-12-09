//! Prefixed Crockford Base32 ULID identifiers (`^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`).

use std::fmt;
use std::str::FromStr;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use thiserror::Error;

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

struct MonotonicUlidState {
    last_ms: u64,
    last_hi: u16,
    last_lo: u64,
    seed_counter: u64,
}

impl MonotonicUlidState {
    const fn new() -> Self {
        Self {
            last_ms: 0,
            last_hi: 0,
            last_lo: 0,
            seed_counter: 1,
        }
    }

    /// Returns the next `(timestamp, rand_hi, rand_lo)` triple. A new millisecond draws fresh
    /// OS entropy so replicas sharing a PID (containers run as PID 1) and start time cannot emit
    /// the same IDs; within one millisecond the 80-bit part is incremented for monotonicity.
    fn advance(&mut self, now_ms: u64) -> (u64, u16, u64) {
        if now_ms > self.last_ms {
            self.last_ms = now_ms;
            self.seed_counter = self.seed_counter.wrapping_add(1);
            let (hi, lo) = fresh_entropy().unwrap_or_else(|| self.fallback_entropy(now_ms));
            // Keep the top bit clear so at least 2^79 monotonic increments fit in one millisecond.
            self.last_hi = hi & 0x7FFF;
            self.last_lo = lo;
        } else {
            let (next_lo, carry) = self.last_lo.overflowing_add(1);
            self.last_lo = next_lo;
            if carry {
                let (next_hi, hi_carry) = self.last_hi.overflowing_add(1);
                self.last_hi = next_hi;
                if hi_carry {
                    self.last_ms = self.last_ms.saturating_add(1) & 0x0000_FFFF_FFFF_FFFF;
                }
            }
        }
        (self.last_ms, self.last_hi, self.last_lo)
    }

    /// Deterministic mix used only when the OS CSPRNG is unavailable. It keeps generation
    /// infallible (typed IDs expose `generate() -> Self`); ordering within the process still holds.
    fn fallback_entropy(&self, now_ms: u64) -> (u16, u64) {
        let pid = u64::from(std::process::id());
        let lo = self
            .seed_counter
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(pid.rotate_left(17))
            ^ now_ms.rotate_left(31);
        let hi = u16::try_from((self.seed_counter >> 48) ^ (pid & 0xFFFF)).unwrap_or(u16::MAX);
        (hi, lo)
    }
}

fn fresh_entropy() -> Option<(u16, u64)> {
    let mut buf = [0u8; 10];
    getrandom::fill(&mut buf).ok()?;
    let [h0, h1, l0, l1, l2, l3, l4, l5, l6, l7] = buf;
    Some((
        u16::from_le_bytes([h0, h1]),
        u64::from_le_bytes([l0, l1, l2, l3, l4, l5, l6, l7]),
    ))
}

static MONO_STATE: Mutex<MonotonicUlidState> = Mutex::new(MonotonicUlidState::new());

/// Errors returned when constructing or parsing a [`PrefixedUlid`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UlidError {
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

fn is_valid_prefix(prefix: &str) -> bool {
    let bytes = prefix.as_bytes();
    (3..=4).contains(&bytes.len()) && bytes.iter().all(u8::is_ascii_lowercase)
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
    String::from_utf8(out.to_vec()).unwrap_or_else(|_| "00000000000000000000000000".to_owned())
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
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0u64, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            & 0x0000_FFFF_FFFF_FFFF;

        let (ts_ms, rand_hi, rand_lo) = MONO_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .advance(now_ms);

        let body = encode_ulid_body(ts_ms, rand_hi, rand_lo);
        Ok(Self(format!("{prefix}_{body}")))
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
        let body = encode_ulid_body(timestamp_ms, rand_hi, rand_lo);
        Ok(Self(format!("{prefix}_{body}")))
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

macro_rules! define_typed_id {
    ($(#[$meta:meta])* $name:ident, $prefix:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(PrefixedUlid);

        impl $name {
            /// Canonical prefix for this identifier type.
            pub const PREFIX: &'static str = $prefix;

            /// Parses and validates a string with the required prefix.
            pub fn parse(raw: &str) -> Result<Self, UlidError> {
                PrefixedUlid::parse_with_prefix(Self::PREFIX, raw).map(Self)
            }

            /// Generates a new monotonic identifier with this type's prefix.
            #[must_use]
            pub fn generate() -> Self {
                match PrefixedUlid::generate(Self::PREFIX) {
                    Ok(id) => Self(id),
                    Err(_) => Self(PrefixedUlid(format!(
                        "{}_00000000000000000000000000",
                        Self::PREFIX
                    ))),
                }
            }

            /// Constructs a deterministic identifier from explicit parts.
            #[must_use]
            pub fn from_parts(timestamp_ms: u64, rand_hi: u16, rand_lo: u64) -> Self {
                match PrefixedUlid::from_parts(Self::PREFIX, timestamp_ms, rand_hi, rand_lo) {
                    Ok(id) => Self(id),
                    Err(_) => Self(PrefixedUlid(format!(
                        "{}_00000000000000000000000000",
                        Self::PREFIX
                    ))),
                }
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
    fn independent_generators_in_same_millisecond_do_not_collide() {
        // Two replicas with the same PID, start time and counter must still diverge.
        let now_ms = 1_767_225_600_000;
        let a = MonotonicUlidState::new().advance(now_ms);
        let b = MonotonicUlidState::new().advance(now_ms);
        assert_eq!(a.0, b.0);
        assert_ne!(
            (a.1, a.2),
            (b.1, b.2),
            "entropy must come from the OS CSPRNG"
        );
        assert!(a.1 <= 0x7FFF && b.1 <= 0x7FFF);
    }
}
