//! Level 3 Headless OEM SDK: Native Rust Local API + Mozilla `uniffi = "=0.31.0"` facade.

pub mod facade;
#[cfg(test)]
mod tests;

pub use facade::{
    EngineHandle, LocalHeadlessEngine, LocalOperationInput, LocalOperationResult, LocalUnitOfWork,
    UnitOfWorkHandle,
};

use aifina_core::{
    CurrencyCode as CoreCurrency, PrefixedUlid as CoreUlid, RationalRate, RoundingMode, WireMoney,
    money::validate_canonical_int_string,
};

uniffi::setup_scaffolding!();

/// Structured RFC 9457 / FFI boundary error returned to polyglot OEM callers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum AifinaFfiError {
    /// RFC 9457 problem with actionable `hint`.
    #[error("[{code}] {title}: {detail}")]
    Problem {
        /// HTTP status (`400..=599`).
        status: u16,
        /// Machine code (`aifina.<domain>.<reason>`).
        code: String,
        /// RFC 9457 URN.
        type_uri: String,
        /// Summary.
        title: String,
        /// Detail.
        detail: String,
        /// Remediation hint.
        hint: String,
        /// Retryable flag.
        retryable: bool,
        /// Resource URI.
        instance: String,
    },
    /// Invalid prefixed ULID.
    #[error("invalid prefixed ULID `{value}`")]
    InvalidUlid {
        /// Raw input.
        value: String,
        /// Expected format.
        expected_prefix: String,
    },
    /// Invalid ISO 4217 currency code.
    #[error("invalid ISO-4217 currency `{value}`")]
    InvalidCurrency {
        /// Raw input.
        value: String,
    },
    /// UnitOfWork already finalized or expired.
    #[error("unit of work already finalized or expired")]
    TransactionClosed,
    /// Internal runtime error.
    #[error("OEM runtime error: {message}")]
    Runtime {
        /// Diagnostic message.
        message: String,
    },
}

pub(crate) fn problem(
    status: u16,
    code: &str,
    detail: impl Into<String>,
    hint: &str,
) -> AifinaFfiError {
    let tail = code
        .strip_prefix("aifina.")
        .unwrap_or(code)
        .replace(['.', '_'], ":");
    AifinaFfiError::Problem {
        status,
        code: code.into(),
        type_uri: format!("urn:aifina:problem:{tail}"),
        title: code.into(),
        detail: detail.into(),
        hint: hint.into(),
        retryable: false,
        instance: "urn:aifina:oem".into(),
    }
}

pub(crate) fn err422(code: &str, detail: impl Into<String>) -> AifinaFfiError {
    problem(
        422,
        code,
        detail,
        "Fix invalid monetary, rate, or ledger input.",
    )
}

/// UniFFI custom type backed directly by `aifina_core::PrefixedUlid`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PrefixedUlid(CoreUlid);

impl PrefixedUlid {
    /// Parses a canonical prefixed ULID via `aifina_core::PrefixedUlid::parse`.
    pub fn parse(raw: &str) -> Result<Self, AifinaFfiError> {
        let ep = "3-4 lowercase prefix + 26-char ULID".into();
        CoreUlid::parse(raw)
            .map(Self)
            .map_err(|_| AifinaFfiError::InvalidUlid {
                value: raw.into(),
                expected_prefix: ep,
            })
    }
    /// Wraps a core ULID.
    pub const fn from_core(inner: CoreUlid) -> Self {
        Self(inner)
    }
    /// Returns the raw string.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

uniffi::custom_type!(PrefixedUlid, String, {
    lower: |u| u.0.as_str().to_owned(),
    try_lift: |s| PrefixedUlid::parse(&s).map_err(Into::into),
});

/// UniFFI custom type backed directly by `aifina_core::CurrencyCode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CurrencyCode(CoreCurrency);

impl CurrencyCode {
    /// Parses a 3-letter uppercase ISO 4217 code via `aifina_core::CurrencyCode::parse`.
    pub fn parse(raw: &str) -> Result<Self, AifinaFfiError> {
        CoreCurrency::parse(raw)
            .map(Self)
            .map_err(|_| AifinaFfiError::InvalidCurrency { value: raw.into() })
    }
    /// Wraps a core currency code.
    pub const fn from_core(inner: CoreCurrency) -> Self {
        Self(inner)
    }
    /// Extracts the core currency code.
    pub const fn into_core(self) -> CoreCurrency {
        self.0
    }
    /// Returns the 3-letter ASCII code.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

uniffi::custom_type!(CurrencyCode, String, {
    lower: |c| c.0.as_str().to_owned(),
    try_lift: |s| CurrencyCode::parse(&s).map_err(Into::into),
});

/// Exact monetary amount on the OEM FFI boundary: canonical base-10 string minor units (`0` float).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct MoneyWire {
    /// Canonical base-10 integer string (e.g. `"999999999999999"`, `"9007199254740993"`).
    pub minor: String,
    /// ISO 4217 currency code.
    pub currency: CurrencyCode,
}

impl MoneyWire {
    /// Builds from `aifina_core::WireMoney`.
    pub fn from_wire_money(m: WireMoney) -> Self {
        Self {
            minor: m.minor.to_string(),
            currency: CurrencyCode::from_core(m.currency),
        }
    }
    /// Validates strictly positive canonical base-10 minor units (`1..=i64::MAX`).
    pub fn parse_positive(&self) -> Result<WireMoney, AifinaFfiError> {
        validate_canonical_int_string(&self.minor)
            .map_err(|e| err422("aifina.validation.invalid_money", e.to_string()))?;
        let minor: i64 = self
            .minor
            .parse()
            .map_err(|_| err422("aifina.validation.invalid_money", "overflow"))?;
        if minor <= 0 {
            return Err(err422("aifina.ledger.amount_out_of_range", "minor <= 0"));
        }
        Ok(WireMoney::new(minor, self.currency.into_core()))
    }
}

/// Exact rational rate (`num / den`, strictly `den > 0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct RationalRateWire {
    /// Signed numerator.
    pub num: i64,
    /// Strictly positive denominator.
    pub den: i64,
}

impl RationalRateWire {
    /// Converts to `aifina_core::RationalRate`.
    pub fn to_core(self) -> Result<RationalRate, AifinaFfiError> {
        RationalRate::new(self.num, self.den)
            .map_err(|e| err422("aifina.tax.invalid_rate", e.to_string()))
    }
}

/// Explicit rounding policy (intentionally NO `Default`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum RoundingModeWire {
    /// Half away from zero.
    HalfUp,
    /// Banker's rounding.
    HalfEven,
    /// Floor toward negative infinity.
    Floor,
    /// Ceil toward positive infinity.
    Ceil,
    /// Whole currency unit half-away-from-zero.
    WholeUnitHalfUp,
}

impl RoundingModeWire {
    /// Converts to `aifina_core::RoundingMode`.
    pub const fn into_core(self) -> RoundingMode {
        match self {
            Self::HalfUp => RoundingMode::HalfUp,
            Self::HalfEven => RoundingMode::HalfEven,
            Self::Floor => RoundingMode::Floor,
            Self::Ceil => RoundingMode::Ceil,
            Self::WholeUnitHalfUp => RoundingMode::WholeUnitHalfUp,
        }
    }
}

/// Debit or credit side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum EntrySideWire {
    /// Debit side.
    Debit,
    /// Credit side.
    Credit,
}

/// Candidate journal leg staged inside [`UnitOfWorkHandle`].
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct JournalLegWire {
    /// Account code.
    pub account_code: String,
    /// Debit or credit side.
    pub side: EntrySideWire,
    /// Positive canonical amount.
    pub amount: MoneyWire,
    /// Optional memo.
    pub memo: Option<String>,
}

/// Configuration for [`EngineHandle::open`].
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct EngineConfig {
    /// Non-empty storage DSN.
    pub database_url: String,
    /// Worker threads (`1..=32`).
    pub worker_threads: u32,
    /// Auto-rollback TTL in seconds (`0` defaults to `30`).
    pub uow_ttl_seconds: u32,
}

/// Verified tenant, org, and actor scope.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ActorScope {
    /// Tenant ULID.
    pub tenant_id: PrefixedUlid,
    /// Organization ULID.
    pub org_id: PrefixedUlid,
    /// Actor ULID.
    pub actor_id: PrefixedUlid,
}

/// Receipt emitted after a balanced journal commit.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PostedJournalWire {
    /// Fresh monotonic `JournalEntryId`.
    pub journal_id: PrefixedUlid,
    /// Total debit (= credit) amount.
    pub debit_total: MoneyWire,
}
