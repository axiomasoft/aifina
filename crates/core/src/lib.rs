//! Layer 0 pure core facade for AiFina 2.0 (`#![forbid(unsafe_code)]`, 0 I/O, 0 runtime deps).
//!
//! Re-exports all universal Layer 0 primitives from [`erp_sdk_core`] and adds AiFina-only
//! accounting identifiers (`AccountId`, `AssetId`, `JournalEntryId`, `PaymentId`, `TaxId`) and
//! product RFC 9457 error catalog (`PRODUCT_PROBLEM_CODES`, `urn:aifina:problem:*`).

#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]

pub use erp_sdk_core::{
    context, define_typed_id, domain, event, fencing, jcs, module, money, pagination, redacted,
    search, ui_ext,
};

pub mod problem;
pub mod ulid;

pub use erp_sdk_core::context::{ActorKind, RingBuffer, RingBufferResume, TenantCtx, UnitOfWork};
pub use erp_sdk_core::domain::money_allocation::{
    AllocationError, MoneyAllocation, PlannedTargetDelta, TargetBucket,
};
pub use erp_sdk_core::event::{EventEnvelope, EventKind, EventMetadata, TypedEventEnvelope};
pub use erp_sdk_core::fencing::{
    EpochPair, FencingToken, IdempotencyDecision, LeaseRecord, LeaseState, OutcomeState,
    RetryClass, RetryPolicy,
};
pub use erp_sdk_core::jcs::{
    IJSON_MAX_SAFE_INT, IJSON_MIN_SAFE_INT, JcsError, LexicalJsonError, canonicalize_jcs_bytes,
    canonicalize_jcs_string, canonicalize_jcs_value, jcs_sha256_hex, scan_json_strict,
};
pub use erp_sdk_core::module::{
    FeatureFlagSpec, ModuleDependency, ModuleId, ModuleLifecycleState, ModuleManifest,
    ModuleSettingKind, ModuleSettingSpec, TrustTier,
};
pub use erp_sdk_core::money::{
    BusinessDate, CurrencyCode, CurrencyScale, DateRange, FX_RATE_MAX_SCALED, FX_RATE_SCALE,
    FxRate, MAX_GL_MINOR, MAX_SAFE_MONEY_MINOR, Money, MoneyError, OrgTimeZone, QtyMicro,
    QtyScaled11, RationalRate, RoundingMode, RoundingPolicy, WireMoney, apply_rational_rate,
    convert_fx_i128, div_rounded, mul_ratio_i128,
};
pub use erp_sdk_core::pagination::{
    CursorToken, DEFAULT_PAGE_LIMIT, Envelope, EnvelopeMeta, MAX_CURSOR_LEN, MAX_PAGE_LIMIT,
    PageInfo, PageRequest, PageResponse, ScopedCursorPayload, SortDirection, SortField,
};
pub use erp_sdk_core::redacted::{
    PiiFieldMeta, PiiMarked, PiiSensitivity, REDACTED_PLACEHOLDER, Redacted, serialize_redacted,
};
pub use erp_sdk_core::search::search_norm;
pub use erp_sdk_core::ui_ext::{
    AccessRequirement, MenuGroupDescriptor, ModuleEpochRecord, ModuleEpochStatus,
    NavigationItemDescriptor, NotificationTemplateDescriptor, PlacementScope, RouteDescriptor,
    SearchSourceDescriptor, UI_FORBIDDEN_BOUNDARY_KEYS, UiSlotContribution, UiSlotDeclaration,
};

pub use erp_sdk_core::ulid::{EventId, LeaseId};
pub use problem::{
    CANONICAL_PROBLEM_CODES, PLATFORM_PROBLEM_CODES, PRODUCT_PROBLEM_CODES, ProblemCodeSpec,
    ProblemDetails, ProblemKind, ProblemViolation, ensure_product_catalog_registered,
    is_problem_code, lookup_problem_spec, problem_from_code, register_problem_catalog,
};
pub use ulid::{
    AccountId, ActorId, AssetId, CommandReceiptId, CustomRecordId, DecisionRefId, DeviceId,
    DocumentId, ExtensionId, JournalEntryId, OrgId, PartyId, PaymentId, PrefixedUlid,
    SECRET_TOKEN_BYTES, SecretToken, SecretTokenError, SessionId, StockId, TaxId, TenantId,
    UlidError,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-core";
