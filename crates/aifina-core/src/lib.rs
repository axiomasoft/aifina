//! Layer 0 pure core primitives for AiFina 2.0 (`#![forbid(unsafe_code)]`, 0 I/O, 0 runtime deps).
//!
//! Contains:
//! - [`PrefixedUlid`] and strongly-typed domain IDs (`OrgId`, `PartyId`, `DocumentId`, etc.)
//! - [`Money`], [`CurrencyCode`], [`RationalRate`], [`RoundingMode`] (no `Default`),
//!   [`QtyScaled11`], [`QtyMicro`], [`BusinessDate`] (`jiff 0.2`), [`DateRange`]
//! - RFC 8785 JCS canonicalization (`serde_json_canonicalizer =0.4.1`) + lexical JSON scanner
//! - RFC 9457 [`ProblemDetails`] with full 40-code catalog + AI/UI `hint`
//! - [`TenantCtx`], [`ActorKind`], [`UnitOfWork`], [`RingBuffer`]

#![forbid(unsafe_code)]

pub mod context;
pub mod jcs;
pub mod money;
pub mod problem;
pub mod ulid;

pub use context::{ActorKind, RingBuffer, RingBufferResume, TenantCtx, UnitOfWork};
pub use jcs::{
    IJSON_MAX_SAFE_INT, IJSON_MIN_SAFE_INT, JcsError, LexicalJsonError, canonicalize_jcs_bytes,
    canonicalize_jcs_string, canonicalize_jcs_value, jcs_sha256_hex, scan_json_strict,
};
pub use money::{
    BusinessDate, CurrencyCode, DateRange, MAX_GL_MINOR, Money, MoneyError, OrgTimeZone, QtyMicro,
    QtyScaled11, RationalRate, RoundingMode, WireMoney, apply_rational_rate, div_rounded,
};
pub use problem::{
    CANONICAL_PROBLEM_CODES, ProblemCodeSpec, ProblemDetails, ProblemKind, ProblemViolation,
    lookup_problem_spec,
};
pub use ulid::{
    AccountId, ActorId, AssetId, CommandReceiptId, CustomRecordId, DecisionRefId, DocumentId,
    ExtensionId, JournalEntryId, OrgId, PartyId, PaymentId, PrefixedUlid, SessionId, StockId,
    TaxId, TenantId, UlidError,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-core";

pub mod domain;
pub use domain::money_allocation::{
    AllocationError, MoneyAllocation, PlannedTargetDelta, TargetBucket,
};
