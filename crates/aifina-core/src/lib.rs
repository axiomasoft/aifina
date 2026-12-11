//! Layer 0 pure core primitives for AiFina 2.0 (`#![forbid(unsafe_code)]`, 0 I/O, 0 runtime deps).
//!
//! Contains:
//! - [`PrefixedUlid`], [`define_typed_id!`], universal platform IDs (`OrgId`, `PartyId`, `DeviceId`,
//!   etc.), accounting IDs (`AccountId`, `JournalEntryId`, etc.), and CSPRNG [`SecretToken`]
//! - 3-tier [`Money`], [`CurrencyCode`], [`CurrencyScale`], [`FxRate`], [`RationalRate`],
//!   [`RoundingMode`], [`RoundingPolicy`] (no `Default`), checked `i128` helpers
//!   ([`mul_ratio_i128`], [`convert_fx_i128`]), [`QtyScaled11`], [`QtyMicro`], [`BusinessDate`],
//!   and [`DateRange`]
//! - Deterministic Unicode NFC + case-fold [`search_norm`] for Dual-DB search parity
//! - 4-echelon Zero-PII [`Redacted<T>`] wrapper and PII schema metadata hooks
//! - RFC 8785 JCS canonicalization (`serde_json_canonicalizer =0.4.1`) + lexical JSON scanner
//! - RFC 9457 [`ProblemDetails`] split into [`PLATFORM_PROBLEM_CODES`] (`urn:axioma:problem:*`)
//!   and [`PRODUCT_PROBLEM_CODES`] (`urn:aifina:problem:*`)
//! - [`TenantCtx`], [`ActorKind`], [`UnitOfWork`], [`RingBuffer`]

#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

pub mod context;
pub mod domain;
pub mod jcs;
pub mod money;
pub mod problem;
pub mod redacted;
pub mod search;
pub mod ulid;

pub use context::{ActorKind, RingBuffer, RingBufferResume, TenantCtx, UnitOfWork};
pub use domain::money_allocation::{
    AllocationError, MoneyAllocation, PlannedTargetDelta, TargetBucket,
};
pub use jcs::{
    IJSON_MAX_SAFE_INT, IJSON_MIN_SAFE_INT, JcsError, LexicalJsonError, canonicalize_jcs_bytes,
    canonicalize_jcs_string, canonicalize_jcs_value, jcs_sha256_hex, scan_json_strict,
};
pub use money::{
    BusinessDate, CurrencyCode, CurrencyScale, DateRange, FX_RATE_MAX_SCALED, FX_RATE_SCALE,
    FxRate, MAX_GL_MINOR, MAX_SAFE_MONEY_MINOR, Money, MoneyError, OrgTimeZone, QtyMicro,
    QtyScaled11, RationalRate, RoundingMode, RoundingPolicy, WireMoney, apply_rational_rate,
    convert_fx_i128, div_rounded, mul_ratio_i128,
};
pub use problem::{
    CANONICAL_PROBLEM_CODES, PLATFORM_PROBLEM_CODES, PRODUCT_PROBLEM_CODES, ProblemCodeSpec,
    ProblemDetails, ProblemKind, ProblemViolation, lookup_problem_spec,
};
pub use redacted::{
    PiiFieldMeta, PiiMarked, PiiSensitivity, REDACTED_PLACEHOLDER, Redacted, serialize_redacted,
};
pub use search::search_norm;
pub use ulid::{
    AccountId, ActorId, AssetId, CommandReceiptId, CustomRecordId, DecisionRefId, DeviceId,
    DocumentId, ExtensionId, JournalEntryId, OrgId, PartyId, PaymentId, PrefixedUlid,
    SECRET_TOKEN_BYTES, SecretToken, SecretTokenError, SessionId, StockId, TaxId, TenantId,
    UlidError,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-core";
