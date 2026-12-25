//! Versioned (`v2`) interactive bank statement import attempt contract.
//!
//! Separates staging/parsing, review/selection, atomic acceptance, cancellation,
//! and post-drop lookup from the legacy immediate `bank.statements.import_file`
//! command. Unknown or unannounced write versions are rejected before mutation
//! and never fall back implicitly to the legacy command.

use aifina_core::{
    ActorId, DateRange, OrgId, PaymentId, ProblemDetails, WireMoney, jcs_sha256_hex,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Legacy immediate import command key preserved for explicit callers only.
pub const LEGACY_IMPORT_COMMAND: &str = "bank.statements.import_file";
/// Legacy queued bank pull command key preserved for explicit callers only.
pub const LEGACY_SYNC_COMMAND: &str = "bank.connections.sync";
/// Current interactive import contract schema version.
pub const INTERACTIVE_IMPORT_VERSION: &str = "2";
/// Versions recognized by this core build.
pub const KNOWN_INTERACTIVE_VERSIONS: &[&str] = &[INTERACTIVE_IMPORT_VERSION];

/// Stage a bank statement file for safe parsing without modifying ledger or account state.
pub const STAGE_FILE_COMMAND: &str = "bank.statements.attempt.stage_file";
/// Queue an asynchronous bank API pull bound to a caller intent key.
pub const REQUEST_SYNC_COMMAND: &str = "bank.statements.attempt.request_sync";
/// Atomically accept a reviewed selection bound to the current preview version.
pub const ACCEPT_COMMAND: &str = "bank.statements.attempt.accept";
/// Cancel a staged/reviewed attempt with zero movements or drafts created.
pub const CANCEL_COMMAND: &str = "bank.statements.attempt.cancel";

/// Read an interactive attempt and its per-account results.
pub const READ_ATTEMPT_QUERY: &str = "bank.statements.attempt";
/// Recover an attempt after network loss by scoped caller intent key.
pub const LOOKUP_BY_INTENT_QUERY: &str = "bank.statements.attempt.by_intent";
/// Read permitted unprocessed lines with reason codes and remediation actions.
pub const UNPROCESSED_REPORT_QUERY: &str = "bank.statements.attempt.unprocessed";
/// Read an account acceptance receipt by caller intent key.
pub const READ_RECEIPT_QUERY: &str = "bank.statements.attempt.receipt";

/// Transport channel pairing a thin client renderer with the unified Rust core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ClientChannel {
    /// Offline desktop/mobile Flutter client over native `flutter_rust_bridge` v2.
    NativeBridge,
    /// Cloud/on-prem Vue 3.5 browser client over HTTPS OpenAPI 3.1.
    WebOpenApi,
}

/// Source channel that originated an import attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AttemptSourceKind {
    /// Uploaded bank file parsed in `aifina-parser-sandbox`.
    File,
    /// Asynchronous bank API statement pull.
    ApiPoll,
}

/// Lifecycle state of an interactive statement import attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AttemptState {
    /// Job accepted (HTTP 202 / queued) and awaiting worker or parser result.
    Queued,
    /// Safe parsing completed; lines are staged for review with zero account movements.
    Parsed,
    /// Preview snapshot computed with per-line dispositions and version tag.
    Reviewed,
    /// Selected lines atomically committed with receipt and movement references.
    Accepted,
    /// Attempt explicitly cancelled before commit; zero account movements or drafts.
    Cancelled,
    /// Whole container rejected (parse failure, incompatible version, or stale fence).
    Rejected,
}

/// Owner authorized to execute a given lifecycle transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TransitionOwner {
    /// Background sync worker under connection generation and dispatch fence.
    SystemWorker,
    /// Isolated parser host (`aifina-parser-sandbox`).
    StatementParser,
    /// Authenticated human operator with explicit statement ability.
    User,
    /// Writer-locked atomic acceptance transaction.
    CommitEngine,
    /// Reconciliation flow rejecting unrecoverable or mismatched payloads.
    Reconciliation,
}

/// Single allowed edge in the interactive import attempt state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptTransitionRule {
    /// Origin state.
    pub from: AttemptState,
    /// Destination state.
    pub to: AttemptState,
    /// Required transition owner.
    pub owner: TransitionOwner,
    /// Required command or internal transition marker.
    pub action: &'static str,
}

/// Complete authoritative transition table for interactive statement import attempts.
pub const ATTEMPT_TRANSITIONS: &[AttemptTransitionRule] = &[
    AttemptTransitionRule {
        from: AttemptState::Queued,
        to: AttemptState::Parsed,
        owner: TransitionOwner::StatementParser,
        action: "parser.complete",
    },
    AttemptTransitionRule {
        from: AttemptState::Queued,
        to: AttemptState::Parsed,
        owner: TransitionOwner::SystemWorker,
        action: "worker.hold_for_review",
    },
    AttemptTransitionRule {
        from: AttemptState::Queued,
        to: AttemptState::Rejected,
        owner: TransitionOwner::StatementParser,
        action: "parser.reject_container",
    },
    AttemptTransitionRule {
        from: AttemptState::Queued,
        to: AttemptState::Rejected,
        owner: TransitionOwner::Reconciliation,
        action: "worker.reject_scope",
    },
    AttemptTransitionRule {
        from: AttemptState::Queued,
        to: AttemptState::Cancelled,
        owner: TransitionOwner::User,
        action: CANCEL_COMMAND,
    },
    AttemptTransitionRule {
        from: AttemptState::Parsed,
        to: AttemptState::Reviewed,
        owner: TransitionOwner::CommitEngine,
        action: "preview.build",
    },
    AttemptTransitionRule {
        from: AttemptState::Parsed,
        to: AttemptState::Cancelled,
        owner: TransitionOwner::User,
        action: CANCEL_COMMAND,
    },
    AttemptTransitionRule {
        from: AttemptState::Reviewed,
        to: AttemptState::Reviewed,
        owner: TransitionOwner::User,
        action: "preview.refresh_selection",
    },
    AttemptTransitionRule {
        from: AttemptState::Reviewed,
        to: AttemptState::Accepted,
        owner: TransitionOwner::CommitEngine,
        action: ACCEPT_COMMAND,
    },
    AttemptTransitionRule {
        from: AttemptState::Reviewed,
        to: AttemptState::Cancelled,
        owner: TransitionOwner::User,
        action: CANCEL_COMMAND,
    },
];

/// Validate an attempt state transition against [`ATTEMPT_TRANSITIONS`].
pub fn validate_transition(
    from: AttemptState,
    to: AttemptState,
    owner: TransitionOwner,
) -> Result<&'static AttemptTransitionRule, ProblemDetails> {
    ATTEMPT_TRANSITIONS
        .iter()
        .find(|r| r.from == from && r.to == to && r.owner == owner)
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.bank.invalid_attempt_transition",
                format!("transition {from:?} -> {to:?} by {owner:?} is forbidden"),
            )
            .with_status(409)
        })
}

/// Mutually exclusive disposition assigned to each parsed statement line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EntryDisposition {
    /// New economic movement not yet stored for this account.
    New,
    /// Verified replay of an existing movement.
    Duplicate,
    /// Ambiguous match or missing classification requiring review.
    PendingReview,
    /// Invalid or forbidden line excluded from acceptance.
    Rejected,
}

/// Date-range evidence status separating empty days from missing statements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CoverageStatus {
    /// Zero-length or empty input file rejected as invalid.
    ZeroLength,
    /// Bank confirmed zero movements with matching opening and closing balances.
    ConfirmedEmptyDay,
    /// No closing/opening balance evidence exists for the requested dates.
    MissingEvidence,
    /// Only a subset of lines or days is covered.
    Partial,
    /// Complete ordered statement with reconciled balance pair.
    Complete,
}

/// Separated per-currency totals ensuring new and duplicate sums are never mixed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrencyTotals {
    /// Sum of incoming credit lines classified as `New`.
    pub new_inflow: WireMoney,
    /// Sum of outgoing debit lines classified as `New`.
    pub new_outflow: WireMoney,
    /// Sum of incoming credit lines classified as `Duplicate`.
    pub duplicate_inflow: WireMoney,
    /// Sum of outgoing debit lines classified as `Duplicate`.
    pub duplicate_outflow: WireMoney,
}

/// Line-level summary returned in preview and unprocessed reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptLineSummary {
    /// Zero-based position inside the parsed source.
    pub line_index: u32,
    /// Mutually exclusive disposition.
    pub disposition: EntryDisposition,
    /// Whether this line is selected for acceptance.
    pub selected: bool,
    /// Machine-readable reason code for pending/rejected lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    /// Existing or created durable movement ID, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement_tx_id: Option<PaymentId>,
}

/// Per-account isolation unit within a multi-account import attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountAttemptResult {
    /// Internal account ID when matched in the connection catalog (`None` for unknown accounts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<PaymentId>,
    /// Raw 20-digit account number reported by the bank source.
    pub account20: String,
    /// `true` when isolated because the account is absent from the organization catalog.
    pub unknown_account: bool,
    /// Date coverage classification.
    pub coverage: CoverageStatus,
    /// Currency-partitioned totals (never mixing currencies or new vs duplicate).
    pub totals_by_currency: BTreeMap<String, CurrencyTotals>,
    /// Per-line dispositions and selection flags.
    pub items: Vec<AttemptLineSummary>,
    /// Committed receipt ID when accepted for this account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_id: Option<PaymentId>,
}

/// Recovery lookup key scoped to the caller, organization, and bank connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntentBinding {
    /// Owning organization ID.
    pub org_id: OrgId,
    /// Calling actor ID.
    pub actor_id: ActorId,
    /// Registered bank connection ID.
    pub connection_id: PaymentId,
    /// Caller-supplied idempotent intent key for recovery after response loss.
    pub intent_key: String,
    /// Negotiated contract version recorded when the attempt was created.
    pub contract_version: String,
    /// Exact command key (never rewritten to [`LEGACY_IMPORT_COMMAND`]).
    pub command_key: String,
    /// Canonical RFC 8785 JCS SHA-256 digest of the bound request body and selection.
    pub request_sha256: String,
}

/// Result of comparing a replayed request digest against a stored [`IntentBinding`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayMatch {
    /// Body and selection match identically; return the recorded receipt with zero new effects.
    ReturnExisting,
}

impl IntentBinding {
    /// Bind a canonical request payload to an intent key via RFC 8785 JCS SHA-256.
    pub fn bind<T: Serialize>(
        org_id: OrgId,
        actor_id: ActorId,
        connection_id: PaymentId,
        intent_key: impl Into<String>,
        contract_version: impl Into<String>,
        command_key: impl Into<String>,
        payload: &T,
    ) -> Result<Self, ProblemDetails> {
        let intent_key = intent_key.into();
        if intent_key.trim().is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.key_missing",
                "intentKey is required",
            )
            .with_status(400));
        }
        let command_key = command_key.into();
        let contract_version = contract_version.into();
        if contract_version == INTERACTIVE_IMPORT_VERSION && command_key == LEGACY_IMPORT_COMMAND {
            return Err(ProblemDetails::from_code(
                "aifina.bank.legacy_fallback_forbidden",
                "interactive v2 import must never dispatch to legacy immediate import",
            )
            .with_status(409));
        }
        let request_sha256 = jcs_sha256_hex(payload).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                .with_status(422)
        })?;
        Ok(Self {
            org_id,
            actor_id,
            connection_id,
            intent_key,
            contract_version,
            command_key,
            request_sha256,
        })
    }

    /// Verify a replayed payload digest against the stored binding.
    pub fn check_replay<T: Serialize>(&self, payload: &T) -> Result<ReplayMatch, ProblemDetails> {
        let incoming = jcs_sha256_hex(payload).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                .with_status(422)
        })?;
        if incoming != self.request_sha256 {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "intentKey reused with modified request body or selection",
            )
            .with_status(409));
        }
        Ok(ReplayMatch::ReturnExisting)
    }
}

/// Server-side contract negotiation policy supporting safe rollback of announcements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportContractPolicy {
    /// Versions currently advertised for new writes.
    pub announced_versions: Vec<String>,
    /// Last version confirmed by this deployment before any rollback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_confirmed_version: Option<String>,
}

/// Outcome of version negotiation for one client request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NegotiatedVersion {
    /// Effective transport channel.
    pub channel: ClientChannel,
    /// Accepted contract version.
    pub version: String,
    /// Guaranteed `false`: core never falls back silently to `bank.statements.import_file`.
    pub fallback_to_legacy: bool,
    /// `true` when admitted purely for reading previously accepted attempts after rollback.
    pub read_only_historical: bool,
}

impl ImportContractPolicy {
    /// Policy announcing interactive v2 imports.
    #[must_use]
    pub fn v2_enabled() -> Self {
        Self {
            announced_versions: vec![INTERACTIVE_IMPORT_VERSION.to_owned()],
            last_confirmed_version: Some(INTERACTIVE_IMPORT_VERSION.to_owned()),
        }
    }

    /// Rollback posture: disable new v2 writes while preserving historical reads by key.
    #[must_use]
    pub fn rollback_disable_v2_announcement(&self) -> Self {
        Self {
            announced_versions: Vec::new(),
            last_confirmed_version: self.last_confirmed_version.clone(),
        }
    }

    /// Negotiate a request version before any storage write.
    pub fn negotiate(
        &self,
        channel: ClientChannel,
        requested_version: &str,
        is_write: bool,
    ) -> Result<NegotiatedVersion, ProblemDetails> {
        let known = KNOWN_INTERACTIVE_VERSIONS.contains(&requested_version);
        if !known {
            return Err(ProblemDetails::from_code(
                "aifina.bank.unsupported_import_version",
                format!(
                    "import contract version '{requested_version}' unsupported on {channel:?}; fallbackToLegacy=false"
                ),
            )
            .with_status(426));
        }
        let announced = self
            .announced_versions
            .iter()
            .any(|v| v == requested_version);
        if is_write && !announced {
            return Err(ProblemDetails::from_code(
                "aifina.bank.import_version_disabled",
                format!(
                    "import contract version '{requested_version}' disabled for new writes on {channel:?}; fallbackToLegacy=false"
                ),
            )
            .with_status(409));
        }
        Ok(NegotiatedVersion {
            channel,
            version: requested_version.to_owned(),
            fallback_to_legacy: false,
            read_only_historical: !is_write && !announced,
        })
    }
}

/// Interactive attempt snapshot returned by preview, accept, cancel, and intent lookup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportAttemptView {
    /// Contract version recorded on creation.
    pub contract_version: String,
    /// Durable attempt ID.
    pub attempt_id: PaymentId,
    /// Scoped recovery key.
    pub intent_key: String,
    /// Monotonic preview/selection revision incremented on every review update.
    pub preview_version: u64,
    /// Current lifecycle state.
    pub state: AttemptState,
    /// Source channel.
    pub source_kind: AttemptSourceKind,
    /// Inclusive requested statement period.
    pub period: DateRange,
    /// Originating bank connection ID when bound to a registered connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<PaymentId>,
    /// Agreed bank booking timezone (IANA identifier, e.g. `"Europe/Moscow"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_timezone: Option<String>,
    /// Canonical SHA-256 digest of the parsed source payload or batch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_sha256: Option<String>,
    /// Monotonic source revision (1 for initial upload, incremented on corrected re-upload).
    #[serde(default)]
    pub source_version: u64,
    /// Prior attempt superseded when a corrected source version is staged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes_attempt_id: Option<PaymentId>,
    /// Per-account results isolated from one another.
    pub accounts: Vec<AccountAttemptResult>,
    /// Legacy command fallback flag (always `false` for interactive attempts).
    pub legacy_fallback_used: bool,
}

pub mod examples;

#[cfg(test)]
#[path = "statement_import_tests.rs"]
mod tests;
