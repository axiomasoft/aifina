//! Versioned (`v2`) month-close readiness and exception-action contract.
//!
//! Distinguishes a confirmed zero from incomplete pages, unavailable/forbidden providers,
//! version conflicts, and unknown external outcomes. Warning acknowledgements never waive
//! blocking findings and never carry across snapshot or policy revisions.

/// Multi-source read-only month-close readiness aggregator (`J05b`).
#[path = "readiness/aggregate.rs"]
pub mod aggregate;
/// Paged confirmed posting batch readiness contract (`J04e`).
#[path = "readiness/batches.rs"]
pub mod batches;
/// Paged primary-document draft readiness adapter contract (`J04b`).
#[path = "readiness/drafts.rs"]
pub mod drafts;
#[path = "readiness/eval.rs"]
mod eval;
/// Paged external exchange receipt readiness contract (`J04g`).
#[path = "readiness/exchange.rs"]
pub mod exchange;
/// Paged subledger import reconciliation readiness contract (`J04c`).
#[path = "readiness/imports.rs"]
pub mod imports;
/// Paged original/duplicate pair resolution readiness contract (`J04f`).
#[path = "readiness/originals.rs"]
pub mod originals;
/// Paged expected shift handover readiness contract (`J04d`).
#[path = "readiness/shifts.rs"]
pub mod shifts;

pub use aggregate::{
    AggregatedMonthCloseReadiness, BOUNDARY_DATE_MISMATCH, DuplicateFindingLink,
    FOREIGN_ORG_RESPONSE_DROPPED, LEGACY_FINDING_ORIGIN_UNKNOWN, MandatorySourcePorts,
    ReadinessAggregationInput, ReadinessSourceError, aggregate_month_close_readiness,
};
pub use eval::{
    apply_warning_acknowledgement, compute_readiness_digest, evaluate_readiness,
    legacy_precheck_to_readiness_v2, validate_readiness_v2,
};

use aifina_core::{ProblemDetails, canonicalize_jcs_string};
use serde::{Deserialize, Serialize};

use super::finding_ref::FindingReferenceV2;
use super::month_close_err;
use super::precheck::PrecheckSeverity;

/// Schema version tag for versioned month-close readiness reports.
pub const READINESS_SCHEMA_V2: &str = "2";
/// Reason code emitted when a legacy v1 precheck report lacks provider completeness metadata.
pub const LEGACY_V1_MISSING_COMPLETENESS: &str = "legacy_v1_missing_completeness";

/// Jurisdiction- and product-agnostic provider participating in month-close readiness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReadinessProviderKind {
    /// Core ledger Stage 0 precheck evaluator.
    LedgerPrecheck,
    /// Unposted primary document drafts in the period.
    DocumentDrafts,
    /// External subledger import stream reconciliation.
    SubledgerImport,
    /// Operational shift handover confirmations.
    ShiftHandover,
    /// Confirmed posting batch completeness.
    PostingBatch,
    /// Source original / duplicate resolution.
    OriginalMatching,
    /// External electronic document exchange responses.
    ExternalExchange,
}

impl ReadinessProviderKind {
    /// Default responsible role key for resolving exceptions in this provider.
    #[must_use]
    pub const fn default_assignee_role(self) -> &'static str {
        match self {
            Self::LedgerPrecheck => "chief_accountant",
            Self::DocumentDrafts => "accountant",
            Self::SubledgerImport => "import_owner",
            Self::ShiftHandover => "shift_owner",
            Self::PostingBatch => "batch_operator",
            Self::OriginalMatching => "archive_reviewer",
            Self::ExternalExchange => "exchange_operator",
        }
    }
}

/// Snapshot boundary checked by one provider for deterministic slice comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadBoundary {
    /// Monotonic cursor, sequence, or watermark read up to by the provider.
    pub watermark: String,
    /// Immutable snapshot or reconciliation version identifier.
    pub snapshot_version: String,
    /// True iff all pages up to `watermark` were read without truncation.
    pub page_complete: bool,
    /// Expected total count when reported by the provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_count: Option<u64>,
    /// Actual count observed within the read boundary.
    pub observed_count: u64,
    /// Civil cutoff date (`YYYY-MM-DD`).
    pub as_of_date: String,
}

/// Explicit completeness state separating confirmed zero from every non-ready condition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProviderState {
    /// Read completed to the boundary and confirmed zero pending items.
    ConfirmedZero,
    /// Read completed to the boundary with all items reconciled and zero open obstacles.
    Clear,
    /// Open blocking and/or warning findings exist for this provider.
    HasFindings {
        /// Count of blocking findings.
        blocking_count: u32,
        /// Count of warning findings.
        warning_count: u32,
    },
    /// Provider returned an incomplete page or truncated result.
    IncompletePage {
        /// Observed items or groups.
        observed_count: u64,
        /// Expected items or groups, when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_count: Option<u64>,
    },
    /// Mandatory or optional provider could not be reached. Never equals zero.
    Unavailable {
        /// Machine-readable unavailability reason.
        reason_code: String,
    },
    /// Caller lacks permission to inspect provider details; obstacle signal stays visible.
    Forbidden {
        /// Machine-readable refusal reason.
        reason_code: String,
    },
    /// Two conflicting versions must be reviewed before selection.
    VersionConflict {
        /// Local or proposed version label.
        local_version: String,
        /// Current authoritative version label.
        current_version: String,
    },
    /// External submission outcome is unknown after response loss; reconcile by original key.
    UnknownOutcome {
        /// Original idempotency/operation key used for reconciliation.
        source_key: String,
    },
}

impl ProviderState {
    /// Returns true iff this state proves the provider is complete with zero blockers.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::ConfirmedZero | Self::Clear)
    }

    /// Returns true iff this state represents a confirmed zero (never true for unavailable/incomplete).
    #[must_use]
    pub const fn is_confirmed_zero(&self) -> bool {
        matches!(self, Self::ConfirmedZero)
    }

    /// True iff this state requires blocking month-close when the provider is mandatory.
    #[must_use]
    pub const fn is_blocking_when_required(&self) -> bool {
        match self {
            Self::ConfirmedZero | Self::Clear => false,
            Self::HasFindings { blocking_count, .. } => *blocking_count > 0,
            Self::IncompletePage { .. }
            | Self::Unavailable { .. }
            | Self::Forbidden { .. }
            | Self::VersionConflict { .. }
            | Self::UnknownOutcome { .. } => true,
        }
    }
}

/// Snapshot reported by one provider for a readiness check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderReadinessSnapshot {
    /// Provider identity.
    pub provider: ReadinessProviderKind,
    /// Whether this provider is mandatory under the active profile on `as_of_date`.
    pub required: bool,
    /// Active policy/context version (e.g. `p7`, `p8`).
    pub policy_version: String,
    /// Exact read boundary observed by the provider.
    pub boundary: ReadBoundary,
    /// Explicit completeness/readiness state.
    pub state: ProviderState,
    /// Reported count of pending/observed records (`0` alone does not prove readiness).
    pub count: u64,
    /// Address of the underlying case or document; omitted when redacted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub case_ref: Option<String>,
    /// Role responsible for clearing an obstacle in this provider.
    pub assignee_role: String,
    /// True iff sensitive details were hidden while preserving the obstacle signal.
    #[serde(default)]
    pub details_redacted: bool,
}

/// Lifecycle state of an individual readiness exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExceptionStatus {
    /// Open and still awaiting action.
    Open,
    /// Fixed and verified by a fresh reconciliation at the current boundary.
    Resolved,
    /// Warning explicitly acknowledged with author, policy version, snapshot digest, and reason.
    AcknowledgedWarning,
    /// Invalidated by a newer slice or policy version; requires fresh check.
    SupersededByNewSlice,
}

/// Actionable exception item emitted inside a readiness report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadinessException {
    /// Stable exception identifier within the readiness report.
    pub exception_id: String,
    /// Originating provider.
    pub provider: ReadinessProviderKind,
    /// Severity level (`BLOCKING` can never be cleared by warning acknowledgement).
    pub severity: PrecheckSeverity,
    /// Rule or obstacle code (e.g. `MC-36`, `EXCESS_MISMATCH`, `INCOMPLETE_PAGE`).
    pub code: String,
    /// Affected object identifier.
    pub object_ref: String,
    /// Role responsible for remediation.
    pub assignee_role: String,
    /// Address of the underlying case; omitted when caller lacks detail access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub case_ref: Option<String>,
    /// Optional v2 finding origin reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding_ref: Option<FindingReferenceV2>,
    /// Current exception status.
    pub status: ExceptionStatus,
    /// Optional short diagnostic summary (zero raw PII).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_note: Option<String>,
}

/// Immutable audit record acknowledging a single non-blocking warning on an exact slice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WarningAcknowledgement {
    /// Identifier of the acknowledged warning exception.
    pub exception_id: String,
    /// Actor ID recording the acknowledgement.
    pub author_id: String,
    /// Policy version active at acknowledgement time.
    pub policy_version: String,
    /// Exact readiness snapshot digest this acknowledgement applies to.
    pub snapshot_digest: String,
    /// Non-empty business justification.
    pub reason: String,
    /// UTC epoch milliseconds when recorded.
    pub recorded_at_ms: i64,
}

/// Caller action permissions evaluated separately from view permissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadinessPermissions {
    /// May view readiness summary.
    pub can_view: bool,
    /// May acknowledge non-blocking warnings.
    pub can_acknowledge_warning: bool,
    /// May trigger month-close execution.
    pub can_run_close: bool,
}

impl ReadinessPermissions {
    /// Computes separated view/ack/run capabilities from effective ability keys.
    #[must_use]
    pub fn from_abilities(abilities: &[&str]) -> Self {
        let has = |key: &str| abilities.contains(&key);
        let can_run_precheck = has("ledger.month_close.run");
        let can_soft_close = has("ledger.period.soft_close");
        let can_read = has("ledger.entry.read");
        Self {
            can_view: can_read || can_run_precheck || can_soft_close,
            can_acknowledge_warning: can_run_precheck,
            can_run_close: can_soft_close,
        }
    }
}

/// Actions permitted to the current caller for this readiness snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReadinessAction {
    /// Re-run readiness check for the same scope.
    RefreshReadiness,
    /// Reconcile an unknown external outcome using its original key.
    ReconcileByOriginalKey,
    /// Acknowledge an open non-blocking warning on the current slice.
    AcknowledgeWarning,
    /// Proceed to month-close run confirmation.
    RunMonthClose,
}

/// Versioned (`v2`) month-close readiness report pairing provider completeness with exceptions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MonthCloseReadinessV2 {
    /// Contract schema version (strictly `"2"`).
    pub schema_version: String,
    /// Organization ID (`org_...`).
    pub org_id: String,
    /// Book code (`RSBU`, `MGMT`).
    pub book_code: String,
    /// Posting period (`YYYY-MM`).
    pub posting_period: String,
    /// Active policy/context version (e.g. `p7`, `p8`).
    pub policy_version: String,
    /// Snapshot version identifying this readiness slice.
    pub snapshot_version: String,
    /// Deterministic SHA-256 over canonical JCS inputs (`providers` + `exceptions`).
    pub snapshot_digest: String,
    /// True iff all mandatory providers confirmed completeness and zero blocking obstacles remain.
    pub can_execute_close: bool,
    /// True iff every mandatory provider explicitly reported `ConfirmedZero` or `Clear`.
    pub all_required_complete: bool,
    /// True iff legacy v1 input lacked completeness and requires a fresh v2 check.
    pub refresh_required: bool,
    /// True iff every mandatory provider's origin and completeness are confirmed.
    pub origin_confirmed: bool,
    /// Provider snapshots evaluated in this slice.
    pub providers: Vec<ProviderReadinessSnapshot>,
    /// Exceptions across all providers.
    pub exceptions: Vec<ReadinessException>,
    /// Accepted warning acknowledgements bound to this exact `(policy_version, snapshot_digest)`.
    #[serde(default)]
    pub acknowledgements: Vec<WarningAcknowledgement>,
    /// Actions permitted to the caller given both readiness state and role abilities.
    #[serde(default)]
    pub allowed_actions: Vec<ReadinessAction>,
}

impl MonthCloseReadinessV2 {
    /// Serializes this readiness report as canonical RFC 8785 JCS.
    pub fn to_jcs(&self) -> Result<String, ProblemDetails> {
        canonicalize_jcs_string(self).map_err(|e| {
            month_close_err(
                "aifina.ledger.readiness_serialize_failed",
                e.to_string(),
                500,
            )
        })
    }
}
