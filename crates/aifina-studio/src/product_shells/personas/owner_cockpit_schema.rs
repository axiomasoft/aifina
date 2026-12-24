//! Financial overview rendered from treasury and analytics measures supplied by the caller.
use super::{AxfBinding, page};
use crate::axf_compiler::{AxfCompiler, CompiledShell, ShellCommand, ShellPersona, invalid};
use aifina_core::{
    ActorKind, BusinessDate, CurrencyCode, OrgId, PaymentId, ProblemDetails, TenantCtx, WireMoney,
    jcs_sha256_hex,
};
use aifina_ports::{CommandEnvelope, HumanActorProof};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;

/// Neutral operations and actionable financial exceptions.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AxIntent {
    /// Normal operation including scheduled ENP.
    Neutral,
    /// An actual shortfall, loss, delinquency or accounting exception.
    Danger,
}

impl AxIntent {
    fn from_exception(exception: bool) -> Self {
        if exception {
            Self::Danger
        } else {
            Self::Neutral
        }
    }
}

/// Server-authored narrative displayed above the signal strip.
#[derive(Debug, Serialize)]
pub struct AxfNarrativeData {
    /// Forecast summary for the selected horizon.
    pub text: String,
    /// Accounting exceptions can require attention independently of the cash forecast.
    pub intent: AxIntent,
}

/// Dated signed balance in the signal's reporting currency (no text parsing).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalDatedAmount {
    /// Business date of the balance point.
    pub day: BusinessDate,
    /// Signed balance in minor units and ISO 4217 currency.
    pub balance: WireMoney,
}

/// Independent availability state of a rendered owner signal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalState {
    /// Signal value and metadata are ready for display.
    Ready,
    /// Current signal is valid, but no comparable baseline is available.
    MissingComparison,
    /// Signal composition is restricted by the active role or scope.
    Restricted,
    /// Backing snapshot version is missing or invalidated; drilldown is blocked.
    Unavailable,
}

/// Explicit reporting period boundaries carried alongside each signal.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalPeriodBounds {
    /// Inclusive start of the signal period.
    pub period_from: BusinessDate,
    /// Inclusive end of the signal period.
    pub period_to: BusinessDate,
    /// Baseline comparison date when a prior snapshot is attached.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparison_day: Option<BusinessDate>,
}

/// Typed state of a signal's single-metric comparison baseline.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SignalComparisonState {
    /// Prior comparable value in the same currency for `day < as_of_day`.
    Available {
        /// Baseline date.
        day: BusinessDate,
        /// Baseline amount in the reporting currency.
        value: WireMoney,
        /// Signed difference (`current - prior`) for this single metric only.
        delta: WireMoney,
    },
    /// Prior-period comparison was explicitly turned off.
    Disabled {
        /// Machine-readable reason code.
        reason: &'static str,
    },
    /// Prior-period comparison could not be loaded or is restricted.
    Unavailable {
        /// Machine-readable reason code.
        reason: &'static str,
    },
}

/// Drilldown target emitted atomically with its matching label and snapshot version.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalActionTarget {
    /// Stable action identifier (`open_first_gap` or `open_minimum`).
    pub action_id: &'static str,
    /// Typed navigation command (`cash.open_due`).
    pub command: &'static str,
    /// Localized button label formatted from `day` (never parsed from narrative text).
    pub label: String,
    /// Target business date passed directly to the command handler.
    pub day: BusinessDate,
    /// Immutable snapshot version owning this day point.
    pub snapshot_id: String,
    /// Valuation date of the snapshot.
    pub as_of_day: BusinessDate,
    /// Forecast horizon in calendar days (`30` or `90`).
    pub horizon_days: u8,
    /// Shared reporting currency.
    pub currency: CurrencyCode,
    /// Scenario trajectory bound by this action.
    pub scenario: &'static str,
    /// Permissions version confirmed when the target was issued.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions_version: Option<String>,
    /// True for first negative day, false for minimum day.
    pub is_first_gap: bool,
}

/// Pair of explicit action targets distinguishing first deficit and minimum day.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalActionTargets {
    /// Action opening the first negative `p50` day (e.g. 26 Dec on `s7`, 28 Dec on `s8`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_gap: Option<SignalActionTarget>,
    /// Action opening the lowest `p50` day (e.g. 28 Dec on both `s7` and `s8`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<SignalActionTarget>,
}

/// Schema profile controlling whether typed drilldown targets are emitted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CockpitProfile {
    /// Compatible baseline schema without day-drilldown action targets.
    LegacyV1,
    /// Typed signal-target schema separating first deficit and minimum dates.
    SignalTargetsV2,
}

/// Resolve an optional wire profile identifier. Unknown strings return `None`.
pub fn parse_cockpit_profile(raw: Option<&str>) -> Option<CockpitProfile> {
    match raw.map(str::trim) {
        None | Some("") | Some("legacy.v1") | Some("studio.owner_cockpit.v1") => {
            Some(CockpitProfile::LegacyV1)
        }
        Some("signal_targets.v2")
        | Some("studio.owner_cockpit.v2")
        | Some("axioma.screen/1-draft") => Some(CockpitProfile::SignalTargetsV2),
        Some(_) => None,
    }
}

/// Comparison input supplied to [`owner_cockpit_for_profile`].
#[derive(Clone, Copy, Debug)]
pub enum OwnerComparisonInput {
    /// Prior baseline measures for `prior_day < as_of_day`.
    Available {
        /// Prior valuation date.
        prior_day: BusinessDate,
        /// Five comparison measures in the reporting currency.
        measures: OwnerMeasures,
    },
    /// Comparison explicitly disabled by user or caller.
    Disabled {
        /// Machine-readable reason code.
        reason: &'static str,
    },
    /// Comparison missing, unavailable or restricted.
    Unavailable {
        /// Machine-readable reason code.
        reason: &'static str,
    },
}

/// Typed input for [`owner_cockpit_for_profile`] without parsing dates from narrative text.
#[derive(Clone, Debug)]
pub struct OwnerCockpitInput {
    /// Organization owning the forecast and analytics.
    pub org_id: OrgId,
    /// Valuation date of the snapshot.
    pub as_of_day: BusinessDate,
    /// Forecast horizon in calendar days (`30` or `90`).
    pub horizon_days: u8,
    /// Explicit reporting period boundaries.
    pub period_from: BusinessDate,
    /// Inclusive end of the reporting period.
    pub period_to: BusinessDate,
    /// Shared reporting currency.
    pub currency: CurrencyCode,
    /// Verified persisted snapshot identifier (`None` for live unlinked or missing version).
    pub snapshot_id: Option<String>,
    /// Active permissions version token (e.g. `p7`, `p8`).
    pub permissions_version: Option<String>,
    /// When true, requested snapshot version is unavailable; drilldown stops until full refresh.
    pub snapshot_unavailable: bool,
    /// True when the caller is scoped to a restricted direction/slice.
    pub scope_restricted: bool,
    /// Current cash after ENP and protected payroll reserves.
    pub free_cash: WireMoney,
    /// Upcoming unfunded tax reserve.
    pub tax_reserve: WireMoney,
    /// Tax reserve shortfall flag.
    pub tax_reserve_short: bool,
    /// Current management profit month-to-date.
    pub profit_mtd: WireMoney,
    /// Projected median minimum balance.
    pub forecast_minimum: WireMoney,
    /// Current overdue receivables.
    pub overdue_receivables: WireMoney,
    /// Abnormal accounting balance flag.
    pub accounting_red: bool,
    /// First negative `p50` day and signed balance from L06/L08a.
    pub first_deficit: Option<SignalDatedAmount>,
    /// Lowest `p50` day and signed balance from L06/L08a.
    pub minimum: Option<SignalDatedAmount>,
    /// Server-authored narrative text (never parsed for target dates).
    pub narrative_ru: String,
    /// Explicit prior-period comparison state.
    pub comparison: OwnerComparisonInput,
}

/// Extended typed signal metadata serialized flat on v2 profiles only.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AxfSignalDetails {
    /// Snapshot identifier bound to this signal in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    /// Valuation date of the signal snapshot in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub as_of_day: Option<BusinessDate>,
    /// Explicit reporting currency in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<CurrencyCode>,
    /// Forecast horizon in days in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub horizon_days: Option<u8>,
    /// Active permissions version token in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions_version: Option<String>,
    /// Independent signal availability state in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<SignalState>,
    /// Explicit period boundaries in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub period: Option<SignalPeriodBounds>,
    /// Single-metric comparison state and delta in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparison_state: Option<SignalComparisonState>,
    /// First negative `p50` day and signed balance in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_gap: Option<SignalDatedAmount>,
    /// Lowest `p50` day and signed balance in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<SignalDatedAmount>,
    /// Typed action targets whose labels and dates are derived from the same `BusinessDate`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_targets: Option<SignalActionTargets>,
}

/// One monetary signal, including its comparable measure and optional recurring dates.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AxfSignalData {
    /// Current reporting amount.
    pub value: WireMoney,
    /// Previous comparable value supplied by analytics (omitted when comparison is absent).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparison: Option<WireMoney>,
    /// Color-independent semantic token.
    pub intent: AxIntent,
    /// Day-of-month schedule on the ENP card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_days: Option<[u8; 3]>,
    /// Optional v2 metadata kept boxed so `AxfBinding` remains compact.
    #[serde(flatten)]
    pub details: Option<Box<AxfSignalDetails>>,
}

/// Monetary observations in the fixed display order of the five cards.
#[derive(Clone, Copy, Debug)]
pub struct OwnerMeasures {
    /// Cash after the net ENP and protected payroll reserves.
    pub free_cash: WireMoney,
    /// Net tax reserve.
    pub tax_reserve: WireMoney,
    /// Management profit month to date.
    pub profit_mtd: WireMoney,
    /// Projected median minimum balance.
    pub forecast_minimum: WireMoney,
    /// Outstanding overdue receivables.
    pub overdue_receivables: WireMoney,
}

/// Treasury cash measures for one organization and date. The composition layer fills it from
/// the treasury cash gap forecast; Studio stays free of accounting dependencies.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CashOutlook {
    /// Last actual value date of the forecast.
    pub as_of_day: BusinessDate,
    /// Reporting currency shared by every amount.
    pub currency: CurrencyCode,
    /// Cash after the net ENP and protected payroll reserves.
    pub free_cash: WireMoney,
    /// Unfunded tax payments scheduled inside the horizon.
    pub tax_reserve: WireMoney,
    /// A tax payment due soon exceeds the cash left after payroll.
    pub tax_reserve_short: bool,
    /// Projected median minimum balance.
    pub forecast_minimum: WireMoney,
    /// Russian-language explanation of the median scenario.
    pub narrative_ru: String,
}

/// Scoped analytical inputs supplementing the treasury projection.
pub struct OwnerAnalytics {
    /// Organization shared by current and comparison facts.
    pub org_id: OrgId,
    /// Business date of the current close.
    pub as_of_day: BusinessDate,
    /// Current management profit.
    pub profit_mtd: WireMoney,
    /// Current overdue receivables.
    pub overdue_receivables: WireMoney,
    /// The accounting projection flagged a red balance.
    pub accounting_red: bool,
    /// Comparison series for the same organization and reporting currency.
    pub comparison: OwnerMeasures,
}

/// Status of one statement row inside a read-only proposal revision preview.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProposalLineStatus {
    /// Row has an unambiguous category proposal and enters the proposed total.
    Proposed,
    /// Row requires manual review and is kept outside the proposed total.
    Excluded,
}

/// One row of a read-only proposal preview shared with the downstream review screen.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalLine {
    /// Stable unique identifier within the proposal basis.
    pub line_id: String,
    /// Proposed accounting article/category code (may be empty for excluded rows).
    pub category_key: String,
    /// Exact line amount in minor units and ISO 4217 currency.
    pub amount: WireMoney,
    /// Inclusion status in the current proposal revision.
    pub status: ProposalLineStatus,
    /// Optional explanation for an exclusion or manual-review flag.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Immutable scope pinned across preview, revision comparison and decision checks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalScope {
    /// Organization owning the statement and proposal.
    pub org_id: OrgId,
    /// Inclusive start business date.
    pub period_from: BusinessDate,
    /// Inclusive end business date.
    pub period_to: BusinessDate,
    /// Statement or source basis identifier.
    pub basis_ref: String,
    /// Reporting currency shared by all rows.
    pub currency: CurrencyCode,
}

/// Expected impact shown before any approval decision. Preview never mutates balances.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalConsequence {
    /// Total rows in the basis (`proposed_count + excluded_count`).
    pub total_lines: usize,
    /// Count of proposed rows.
    pub proposed_count: usize,
    /// Count of excluded rows remaining outside the proposed total.
    pub excluded_count: usize,
    /// Sum of proposed rows only.
    pub proposed_total: WireMoney,
    /// Sum of excluded rows kept separately.
    pub excluded_total: WireMoney,
    /// Combined sum across proposed and excluded rows.
    pub statement_total: WireMoney,
    /// Preview is strictly read-only and never dispatches payments.
    pub sends_money: bool,
    /// Preview does not create draft entries.
    pub creates_drafts: bool,
    /// Preview does not post accounting entries.
    pub creates_postings: bool,
}

/// Read-only proposal composition handed to the approval review surface.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalPreview {
    /// Organization, period, basis and currency preserved through navigation.
    pub scope: ProposalScope,
    /// Canonical RFC 8785 JCS SHA-256 fingerprint of the scope and sorted rows.
    pub revision_hash: String,
    /// Rows with unambiguous proposals, sorted by `line_id`.
    pub proposed: Vec<ProposalLine>,
    /// Excluded rows kept visible outside the proposed total, sorted by `line_id`.
    pub excluded: Vec<ProposalLine>,
    /// Expected impact summary.
    pub consequence: ProposalConsequence,
    /// Explicitly marks this contract as view-only (no payment execution).
    pub view_only: bool,
    /// Separate permission required to approve a revised composition.
    pub decision_permission: &'static str,
}

/// Kind of change detected between a viewed proposal revision and the current one.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalChangeKind {
    /// Row exists in both revisions with changed category, amount or reason.
    Modified,
    /// Row appeared in the current revision.
    Added,
    /// Row disappeared from the current revision.
    Removed,
    /// Row moved between proposed and excluded sets.
    StatusChanged,
}

/// Row-level delta returned for re-review when the proposal composition drifts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalLineChange {
    /// Stable row identifier.
    pub line_id: String,
    /// Detected change category.
    pub kind: ProposalChangeKind,
    /// Snapshot from the previously viewed revision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<ProposalLine>,
    /// Snapshot from the current revision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<ProposalLine>,
    /// Changed rows are always routed back to manual review.
    pub returned_for_review: bool,
}

/// Comparison result preventing silent approval of a stale proposal revision.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalRevisionDiff {
    /// Shared scope verified across both revisions.
    pub scope: ProposalScope,
    /// Fingerprint of the previously viewed revision.
    pub previous_revision_hash: String,
    /// Fingerprint of the current revision.
    pub current_revision_hash: String,
    /// True whenever the canonical composition changed.
    pub changed: bool,
    /// Proposed rows identical across both revisions, eligible for fresh selection.
    pub unchanged_proposed: Vec<ProposalLine>,
    /// Exact total of `unchanged_proposed`.
    pub unchanged_proposed_total: WireMoney,
    /// Rows that changed and must be reviewed separately.
    pub changed_lines: Vec<ProposalLineChange>,
    /// Exclusions from the current revision kept visible.
    pub excluded: Vec<ProposalLine>,
    /// Exact total of `excluded`.
    pub excluded_total: WireMoney,
    /// True when the prior approval can no longer be confirmed.
    pub requires_reapproval: bool,
    /// Always true: diff calculation is read-only.
    pub view_only: bool,
}

/// Verified read-only decision gate receipt for one exact revision hash.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalDecisionGate {
    /// Scope bound to the verified revision.
    pub scope: ProposalScope,
    /// Exact revision hash verified against the current preview.
    pub revision_hash: String,
    /// Number of proposed rows covered by this revision.
    pub proposed_count: usize,
    /// Exact total of proposed rows covered by this revision.
    pub proposed_total: WireMoney,
    /// Number of excluded rows remaining open.
    pub excluded_count: usize,
    /// Exact total of excluded rows remaining open.
    pub excluded_total: WireMoney,
    /// Gate verification never transmits money or bank orders.
    pub sends_money: bool,
}

const PROPOSAL_DECISION_PERMISSION: &str = "bank.proposal.decide";

fn sum_lines(lines: &[ProposalLine], currency: CurrencyCode) -> Result<WireMoney, ProblemDetails> {
    let mut total: i64 = 0;
    for line in lines {
        let minor = line.amount.minor_in(currency).map_err(invalid)?;
        total = total
            .checked_add(minor)
            .ok_or_else(|| invalid("Proposal total overflows i64"))?;
    }
    Ok(WireMoney::new(total, currency))
}

fn denied(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.permission_denied", detail).with_status(403)
}

/// Typed confirmation boundary for the Owner Action Center.
pub struct OwnerActionCenter;

impl OwnerActionCenter {
    /// Build a command for the authenticated payment pipeline. Its admission and commit
    /// guards verify trusted MFA evidence and bind it to the saved order.
    pub fn confirmed_draft(
        ctx: &TenantCtx,
        order: &PaymentId,
        proof: &HumanActorProof,
        now: i64,
        idempotency_key: String,
    ) -> Result<CommandEnvelope, ProblemDetails> {
        if ctx.actor_kind != ActorKind::Human
            || ctx.actor_id != proof.actor_user_id
            || ctx.session_id != proof.session_id
            || !proof.is_valid_at(now)
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "A fresh session-bound human confirmation is required",
            ));
        }
        Ok(CommandEnvelope {
            command_key: "bank.push_payment_order_draft".into(),
            idempotency_key,
            payload: json!({"orderId":order,"humanProofToken":proof.proof_token}),
        })
    }

    /// Build a view-only proposal preview preserving org, period, basis, proposed rows,
    /// exclusions and expected impact without emitting any payment or posting command.
    pub fn preview_proposal(
        ctx: &TenantCtx,
        scope: ProposalScope,
        lines: Vec<ProposalLine>,
        can_view: bool,
    ) -> Result<ProposalPreview, ProblemDetails> {
        if !can_view || ctx.org_id != scope.org_id {
            return Err(denied("Proposal view permission or organization mismatch"));
        }
        if scope.period_from > scope.period_to || scope.basis_ref.trim().is_empty() {
            return Err(invalid("Invalid proposal period or empty basis reference"));
        }
        let mut by_id = BTreeMap::new();
        for line in lines {
            if line.line_id.trim().is_empty() {
                return Err(invalid("Empty proposal line identifier"));
            }
            let minor = line.amount.minor_in(scope.currency).map_err(invalid)?;
            if minor < 0 {
                return Err(invalid("Negative proposal line amount"));
            }
            if line.status == ProposalLineStatus::Proposed && line.category_key.trim().is_empty() {
                return Err(invalid("Proposed line requires a non-empty category"));
            }
            if by_id.insert(line.line_id.clone(), line).is_some() {
                return Err(invalid("Duplicate proposal line identifier"));
            }
        }
        let mut proposed = Vec::new();
        let mut excluded = Vec::new();
        for line in by_id.into_values() {
            match line.status {
                ProposalLineStatus::Proposed => proposed.push(line),
                ProposalLineStatus::Excluded => excluded.push(line),
            }
        }
        let proposed_total = sum_lines(&proposed, scope.currency)?;
        let excluded_total = sum_lines(&excluded, scope.currency)?;
        let statement_minor = proposed_total
            .minor
            .checked_add(excluded_total.minor)
            .ok_or_else(|| invalid("Statement total overflows i64"))?;
        let revision_hash = jcs_sha256_hex(&(&scope, &proposed, &excluded)).map_err(invalid)?;
        let consequence = ProposalConsequence {
            total_lines: proposed.len() + excluded.len(),
            proposed_count: proposed.len(),
            excluded_count: excluded.len(),
            proposed_total,
            excluded_total,
            statement_total: WireMoney::new(statement_minor, scope.currency),
            sends_money: false,
            creates_drafts: false,
            creates_postings: false,
        };
        Ok(ProposalPreview {
            scope,
            revision_hash,
            proposed,
            excluded,
            consequence,
            view_only: true,
            decision_permission: PROPOSAL_DECISION_PERMISSION,
        })
    }

    /// Compare a previously viewed proposal revision against the current revision.
    /// Modified, added, removed or reclassified lines are always returned for review.
    pub fn compare_proposal_revisions(
        previous: &ProposalPreview,
        current: &ProposalPreview,
    ) -> Result<ProposalRevisionDiff, ProblemDetails> {
        if previous.scope != current.scope {
            return Err(invalid("Proposal scope mismatch during revision diff"));
        }
        fn index(preview: &ProposalPreview) -> BTreeMap<&str, &ProposalLine> {
            preview
                .proposed
                .iter()
                .chain(preview.excluded.iter())
                .map(|line| (line.line_id.as_str(), line))
                .collect()
        }
        let prev_map = index(previous);
        let curr_map = index(current);
        let mut all_ids: Vec<&str> = prev_map.keys().chain(curr_map.keys()).copied().collect();
        all_ids.sort_unstable();
        all_ids.dedup();
        let mut unchanged_proposed = Vec::new();
        let mut changed_lines = Vec::new();
        for id in all_ids {
            match (prev_map.get(id).copied(), curr_map.get(id).copied()) {
                (Some(before), Some(after)) if before == after => {
                    if after.status == ProposalLineStatus::Proposed {
                        unchanged_proposed.push(after.clone());
                    }
                }
                (Some(before), Some(after)) => {
                    let kind = if before.status != after.status {
                        ProposalChangeKind::StatusChanged
                    } else {
                        ProposalChangeKind::Modified
                    };
                    changed_lines.push(ProposalLineChange {
                        line_id: id.into(),
                        kind,
                        before: Some(before.clone()),
                        after: Some(after.clone()),
                        returned_for_review: true,
                    });
                }
                (None, Some(after)) => changed_lines.push(ProposalLineChange {
                    line_id: id.into(),
                    kind: ProposalChangeKind::Added,
                    before: None,
                    after: Some(after.clone()),
                    returned_for_review: true,
                }),
                (Some(before), None) => changed_lines.push(ProposalLineChange {
                    line_id: id.into(),
                    kind: ProposalChangeKind::Removed,
                    before: Some(before.clone()),
                    after: None,
                    returned_for_review: true,
                }),
                (None, None) => {}
            }
        }
        let unchanged_proposed_total = sum_lines(&unchanged_proposed, current.scope.currency)?;
        let changed = previous.revision_hash != current.revision_hash;
        Ok(ProposalRevisionDiff {
            scope: current.scope.clone(),
            previous_revision_hash: previous.revision_hash.clone(),
            current_revision_hash: current.revision_hash.clone(),
            changed,
            unchanged_proposed,
            unchanged_proposed_total,
            changed_lines,
            excluded: current.excluded.clone(),
            excluded_total: current.consequence.excluded_total,
            requires_reapproval: changed,
            view_only: true,
        })
    }

    /// Guard a proposal approval against stale revisions, AI actors, cross-org calls
    /// and missing decision permission without sending money from preview.
    pub fn guard_proposal_decision(
        ctx: &TenantCtx,
        expected_revision_hash: &str,
        current: &ProposalPreview,
        can_decide: bool,
    ) -> Result<ProposalDecisionGate, ProblemDetails> {
        if ctx.actor_kind != ActorKind::Human {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "Human decision is required for a proposal revision",
            )
            .with_status(403));
        }
        if !can_decide || ctx.org_id != current.scope.org_id {
            return Err(denied("Separate proposal decision permission is required"));
        }
        if expected_revision_hash.trim().is_empty()
            || expected_revision_hash != current.revision_hash
        {
            return Err(ProblemDetails::from_code(
                "aifina.studio.stale_proposal_revision",
                "Proposal composition changed since preview; re-review is required",
            )
            .with_status(409));
        }
        Ok(ProposalDecisionGate {
            scope: current.scope.clone(),
            revision_hash: current.revision_hash.clone(),
            proposed_count: current.consequence.proposed_count,
            proposed_total: current.consequence.proposed_total,
            excluded_count: current.consequence.excluded_count,
            excluded_total: current.consequence.excluded_total,
            sends_money: false,
        })
    }
}

/// Resolve the Owner Cockpit from treasury measures and scoped analytics.
pub fn owner_cockpit_schema(
    compiler: &AxfCompiler<'_>,
    org: &OrgId,
    outlook: &CashOutlook,
    analytics: &OwnerAnalytics,
) -> Result<CompiledShell, ProblemDetails> {
    if compiler.persona != ShellPersona::Owner
        || org != &analytics.org_id
        || outlook.as_of_day != analytics.as_of_day
    {
        return Err(invalid(
            "Owner analytics persona, organization or date mismatch",
        ));
    }
    if analytics.overdue_receivables.minor < 0 {
        return Err(invalid("Negative overdue receivables"));
    }
    let previous = analytics.comparison;
    let signals = [
        (
            "free_cash",
            "Free Cash",
            outlook.free_cash,
            previous.free_cash,
            outlook.free_cash.minor < 0,
        ),
        (
            "tax_reserve",
            "ENP reserve",
            outlook.tax_reserve,
            previous.tax_reserve,
            outlook.tax_reserve_short,
        ),
        (
            "profit_mtd",
            "Net profit MTD",
            analytics.profit_mtd,
            previous.profit_mtd,
            analytics.profit_mtd.minor < 0,
        ),
        (
            "forecast_minimum",
            "Forecast minimum",
            outlook.forecast_minimum,
            previous.forecast_minimum,
            outlook.forecast_minimum.minor < 0,
        ),
        (
            "overdue_receivables",
            "Overdue receivables",
            analytics.overdue_receivables,
            previous.overdue_receivables,
            analytics.overdue_receivables.minor > 0,
        ),
    ];
    let mut bindings = BTreeMap::new();
    let mut cards = Vec::new();
    for (id, label, value, comparison, danger) in signals {
        value.minor_in(outlook.currency).map_err(invalid)?;
        comparison.minor_in(outlook.currency).map_err(invalid)?;
        bindings.insert(
            id.into(),
            AxfBinding::AxfSignalData(AxfSignalData {
                value,
                comparison: Some(comparison),
                intent: AxIntent::from_exception(danger),
                scheduled_days: (id == "tax_reserve").then_some([5, 25, 28]),
                details: None,
            }),
        );
        cards.push(json!({"component":"AfCard","id":format!("{id}_card"),"title":label,
            "children":[{"component":"AfKpi","id":id,"label":label,"metricKey":format!("owner.{id}")}]}));
    }
    let mut sections = Vec::new();
    sections.push(json!({"component":"AfSection","id":"overview","title":"Overview","children":[
            {"component":"AfField","id":"narrative","bind":"/narrative/text","fieldKind":"text","label":"Outlook","readonlyIf":"true"}]}));
    bindings.insert(
        "narrative".into(),
        AxfBinding::AxfNarrativeData(AxfNarrativeData {
            text: if analytics.accounting_red {
                format!("{} Обнаружено красное сальдо.", outlook.narrative_ru)
            } else {
                outlook.narrative_ru.clone()
            },
            intent: AxIntent::from_exception(analytics.accounting_red),
        }),
    );
    sections.push(json!({"component":"AfSection","id":"signal_strip","title":"Financial signals","children":cards}));
    sections.push(
        json!({"component":"AfToolbar","id":"owner_action_center","actions":[
        {"actionId":"confirm_draft","label":"Send draft for signature","emphasis":"primary",
         "command":ShellCommand::PushPaymentOrderDraft,"requiresHumanProof":true}]}),
    );
    compiler.compile(
        page(ShellPersona::Owner, "Owner Cockpit", json!(sections))?,
        bindings,
        Default::default(),
    )
}

fn format_day_ru(day: BusinessDate) -> String {
    let d = day.inner();
    let month = match d.month() {
        1 => "января",
        2 => "февраля",
        3 => "марта",
        4 => "апреля",
        5 => "мая",
        6 => "июня",
        7 => "июля",
        8 => "августа",
        9 => "сентября",
        10 => "октября",
        11 => "ноября",
        12 => "декабря",
        _ => "",
    };
    format!("{} {month}", d.day())
}

fn make_action_target(
    action_id: &'static str,
    point: SignalDatedAmount,
    snapshot_id: &str,
    input: &OwnerCockpitInput,
    is_first_gap: bool,
) -> SignalActionTarget {
    SignalActionTarget {
        action_id,
        command: "cash.open_due",
        label: format!("Показать платежи на {}", format_day_ru(point.day)),
        day: point.day,
        snapshot_id: snapshot_id.to_owned(),
        as_of_day: input.as_of_day,
        horizon_days: input.horizon_days,
        currency: input.currency,
        scenario: "p50",
        permissions_version: input.permissions_version.clone(),
        is_first_gap,
    }
}

/// Resolve the Owner Cockpit for a requested schema profile.
///
/// Unknown/unsupported profiles fall back to compatible read-only `LegacyV1` output without
/// attaching new drilldown action targets. In `SignalTargetsV2`, first-deficit and minimum
/// dates, signed amounts, units, states, period bounds and action targets are taken solely
/// from typed inputs and never extracted from narrative text.
pub fn owner_cockpit_for_profile(
    compiler: &AxfCompiler<'_>,
    org: &OrgId,
    raw_profile: Option<&str>,
    input: &OwnerCockpitInput,
) -> Result<CompiledShell, ProblemDetails> {
    if compiler.persona != ShellPersona::Owner || org != &input.org_id {
        return Err(invalid("Owner cockpit persona or organization mismatch"));
    }
    if input.period_from > input.period_to
        || input.as_of_day < input.period_from
        || input.as_of_day > input.period_to
    {
        return Err(invalid("Invalid owner cockpit period boundaries"));
    }
    if !matches!(input.horizon_days, 30 | 90) {
        return Err(invalid("Unsupported forecast horizon"));
    }
    if input.overdue_receivables.minor < 0 {
        return Err(invalid("Negative overdue receivables"));
    }

    let profile = parse_cockpit_profile(raw_profile);
    let snapshot_id = input
        .snapshot_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Unsupported profile: preserve compatible reading with NO new drilldown actions.
    if profile != Some(CockpitProfile::SignalTargetsV2) {
        let zero = WireMoney::new(0, input.currency);
        let comparison_measures = match input.comparison {
            OwnerComparisonInput::Available { measures, .. } => measures,
            OwnerComparisonInput::Disabled { .. } | OwnerComparisonInput::Unavailable { .. } => {
                OwnerMeasures {
                    free_cash: zero,
                    tax_reserve: zero,
                    profit_mtd: zero,
                    forecast_minimum: zero,
                    overdue_receivables: zero,
                }
            }
        };
        let outlook = CashOutlook {
            as_of_day: input.as_of_day,
            currency: input.currency,
            free_cash: input.free_cash,
            tax_reserve: input.tax_reserve,
            tax_reserve_short: input.tax_reserve_short,
            forecast_minimum: input.forecast_minimum,
            narrative_ru: if input.snapshot_unavailable {
                "Запрошенная версия снимка недоступна. Обновите прогноз целиком.".into()
            } else {
                input.narrative_ru.clone()
            },
        };
        let analytics = OwnerAnalytics {
            org_id: input.org_id.clone(),
            as_of_day: input.as_of_day,
            profit_mtd: input.profit_mtd,
            overdue_receivables: input.overdue_receivables,
            accounting_red: input.accounting_red,
            comparison: comparison_measures,
        };
        let mut shell = owner_cockpit_schema(compiler, org, &outlook, &analytics)?;
        if !matches!(input.comparison, OwnerComparisonInput::Available { .. }) {
            for binding in shell.bindings.values_mut() {
                if let AxfBinding::AxfSignalData(sig) = binding {
                    sig.comparison = None;
                }
            }
        }
        return Ok(shell);
    }

    // Validate typed dates and currencies up front; never sum across currencies.
    if let OwnerComparisonInput::Available { prior_day, .. } = input.comparison
        && prior_day >= input.as_of_day
    {
        return Err(invalid("Comparison date must precede as_of_day"));
    }
    for point in [input.first_deficit, input.minimum].into_iter().flatten() {
        point.balance.minor_in(input.currency).map_err(invalid)?;
        if point.day < input.period_from || point.day > input.period_to {
            return Err(invalid("Signal target date falls outside period bounds"));
        }
    }

    let is_unavailable = input.snapshot_unavailable || snapshot_id.is_none();
    let active_snapshot_id = snapshot_id.filter(|_| !input.snapshot_unavailable);
    let signals = [
        (
            "free_cash",
            "Free Cash",
            input.free_cash,
            input.free_cash.minor < 0,
        ),
        (
            "tax_reserve",
            "ENP reserve",
            input.tax_reserve,
            input.tax_reserve_short,
        ),
        (
            "profit_mtd",
            "Net profit MTD",
            input.profit_mtd,
            input.profit_mtd.minor < 0,
        ),
        (
            "forecast_minimum",
            "Forecast minimum",
            input.forecast_minimum,
            input.forecast_minimum.minor < 0,
        ),
        (
            "overdue_receivables",
            "Overdue receivables",
            input.overdue_receivables,
            input.overdue_receivables.minor > 0,
        ),
    ];

    let mut bindings = BTreeMap::new();
    let mut cards = Vec::new();
    for (id, label, value, danger) in signals {
        value.minor_in(input.currency).map_err(invalid)?;
        let (comparison, comparison_state, comparison_day) = match input.comparison {
            OwnerComparisonInput::Available {
                prior_day,
                measures,
            } => {
                let prior = match id {
                    "free_cash" => measures.free_cash,
                    "tax_reserve" => measures.tax_reserve,
                    "profit_mtd" => measures.profit_mtd,
                    "forecast_minimum" => measures.forecast_minimum,
                    _ => measures.overdue_receivables,
                };
                prior.minor_in(input.currency).map_err(invalid)?;
                let diff = value
                    .minor
                    .checked_sub(prior.minor)
                    .ok_or_else(|| invalid("Signal comparison delta overflow"))?;
                (
                    Some(prior),
                    SignalComparisonState::Available {
                        day: prior_day,
                        value: prior,
                        delta: WireMoney::new(diff, input.currency),
                    },
                    Some(prior_day),
                )
            }
            OwnerComparisonInput::Disabled { reason } => {
                (None, SignalComparisonState::Disabled { reason }, None)
            }
            OwnerComparisonInput::Unavailable { reason } => {
                (None, SignalComparisonState::Unavailable { reason }, None)
            }
        };

        let is_forecast = id == "forecast_minimum";
        let state = if is_forecast && input.snapshot_unavailable {
            SignalState::Unavailable
        } else if input.scope_restricted {
            SignalState::Restricted
        } else if !matches!(comparison_state, SignalComparisonState::Available { .. }) {
            SignalState::MissingComparison
        } else {
            SignalState::Ready
        };

        let (first_gap, minimum, action_targets) = if is_forecast && !is_unavailable {
            let sid = active_snapshot_id.ok_or_else(|| invalid("Missing verified snapshot id"))?;
            let targets = SignalActionTargets {
                first_gap: input
                    .first_deficit
                    .map(|p| make_action_target("open_first_gap", p, sid, input, true)),
                minimum: input
                    .minimum
                    .map(|p| make_action_target("open_minimum", p, sid, input, false)),
            };
            let has_any = targets.first_gap.is_some() || targets.minimum.is_some();
            (
                input.first_deficit,
                input.minimum,
                has_any.then_some(targets),
            )
        } else {
            (None, None, None)
        };

        bindings.insert(
            id.into(),
            AxfBinding::AxfSignalData(AxfSignalData {
                value,
                comparison,
                intent: AxIntent::from_exception(danger),
                scheduled_days: (id == "tax_reserve").then_some([5, 25, 28]),
                details: Some(Box::new(AxfSignalDetails {
                    snapshot_id: active_snapshot_id.map(str::to_owned),
                    as_of_day: Some(input.as_of_day),
                    currency: Some(input.currency),
                    horizon_days: Some(input.horizon_days),
                    permissions_version: input.permissions_version.clone(),
                    state: Some(state),
                    period: Some(SignalPeriodBounds {
                        period_from: input.period_from,
                        period_to: input.period_to,
                        comparison_day,
                    }),
                    comparison_state: Some(comparison_state),
                    first_gap,
                    minimum,
                    action_targets,
                })),
            }),
        );
        cards.push(json!({"component":"AfCard","id":format!("{id}_card"),"title":label,
            "children":[{"component":"AfKpi","id":id,"label":label,"metricKey":format!("owner.{id}")}]}));
    }

    let narrative_text = if input.snapshot_unavailable {
        "Запрошенная версия снимка недоступна. Обновите прогноз целиком.".into()
    } else if input.accounting_red {
        format!("{} Обнаружено красное сальдо.", input.narrative_ru)
    } else {
        input.narrative_ru.clone()
    };
    let sections = vec![
        json!({"component":"AfSection","id":"overview","title":"Overview","children":[
            {"component":"AfField","id":"narrative","bind":"/narrative/text","fieldKind":"text","label":"Outlook","readonlyIf":"true"}]}),
        json!({"component":"AfSection","id":"signal_strip","title":"Financial signals","children":cards}),
        json!({"component":"AfToolbar","id":"owner_action_center","actions":[
        {"actionId":"confirm_draft","label":"Send draft for signature","emphasis":"primary",
         "command":ShellCommand::PushPaymentOrderDraft,"requiresHumanProof":true}]}),
    ];
    bindings.insert(
        "narrative".into(),
        AxfBinding::AxfNarrativeData(AxfNarrativeData {
            text: narrative_text,
            intent: AxIntent::from_exception(input.accounting_red || input.snapshot_unavailable),
        }),
    );
    compiler.compile(
        page(ShellPersona::Owner, "Owner Cockpit", json!(sections))?,
        bindings,
        Default::default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{ActorId, CommandReceiptId, SessionId, TenantId};

    fn ctx(org_seq: u64, actor_kind: ActorKind) -> TenantCtx {
        TenantCtx {
            tenant_id: TenantId::from_parts(1, 0, 1),
            org_id: OrgId::from_parts(1, 0, org_seq),
            actor_id: ActorId::from_parts(1, 0, 3),
            actor_kind,
            session_id: SessionId::from_parts(1, 0, 4),
            active_role_id: "owner".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::from_parts(1, 0, 5),
            visible_direction_ids: String::new(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        }
    }

    fn scope(org_seq: u64) -> Result<ProposalScope, ProblemDetails> {
        Ok(ProposalScope {
            org_id: OrgId::from_parts(1, 0, org_seq),
            period_from: BusinessDate::new(2026, 12, 1).map_err(invalid)?,
            period_to: BusinessDate::new(2026, 12, 31).map_err(invalid)?,
            basis_ref: "stmt_S".into(),
            currency: CurrencyCode::RUB,
        })
    }

    fn statement_lines() -> Vec<ProposalLine> {
        let mut lines = Vec::with_capacity(50);
        for i in 1..=47 {
            lines.push(ProposalLine {
                line_id: format!("line_{i:02}"),
                category_key: "expense.operating".into(),
                amount: WireMoney::new(10_000, CurrencyCode::RUB),
                status: ProposalLineStatus::Proposed,
                reason: None,
            });
        }
        for i in 48..=50 {
            lines.push(ProposalLine {
                line_id: format!("line_{i:02}"),
                category_key: String::new(),
                amount: WireMoney::new(10_000, CurrencyCode::RUB),
                status: ProposalLineStatus::Excluded,
                reason: Some("ambiguous_category".into()),
            });
        }
        lines
    }

    #[test]
    fn proposal_revision_detects_drift_and_guards_approval() -> Result<(), ProblemDetails> {
        let owner = ctx(2, ActorKind::Human);
        let initial_lines = statement_lines();
        let mut reversed = initial_lines.clone();
        reversed.reverse();
        let initial =
            OwnerActionCenter::preview_proposal(&owner, scope(2)?, initial_lines.clone(), true)?;
        let reordered = OwnerActionCenter::preview_proposal(&owner, scope(2)?, reversed, true)?;
        assert_eq!(initial.revision_hash, reordered.revision_hash);
        assert_eq!(initial.consequence.total_lines, 50);
        assert_eq!(initial.consequence.proposed_count, 47);
        assert_eq!(initial.consequence.excluded_count, 3);
        assert_eq!(initial.consequence.proposed_total.minor, 470_000);
        assert_eq!(initial.consequence.excluded_total.minor, 30_000);
        assert_eq!(initial.consequence.statement_total.minor, 500_000);
        assert!(initial.view_only);
        assert!(!initial.consequence.sends_money);
        assert!(!initial.consequence.creates_drafts);
        assert!(!initial.consequence.creates_postings);
        assert_eq!(initial.decision_permission, "bank.proposal.decide");
        let wire = serde_json::to_value(&initial).map_err(invalid)?;
        assert_eq!(wire["consequence"]["proposedTotal"]["minor"], "470000");
        assert_eq!(wire["consequence"]["excludedTotal"]["minor"], "30000");

        // Mutate one proposed row in another session.
        let mut drifted_lines = initial_lines.clone();
        drifted_lines[11].category_key = "expense.travel".into();
        let drifted = OwnerActionCenter::preview_proposal(&owner, scope(2)?, drifted_lines, true)?;
        let diff = OwnerActionCenter::compare_proposal_revisions(&initial, &drifted)?;
        assert!(diff.changed && diff.requires_reapproval && diff.view_only);
        assert_eq!(diff.unchanged_proposed.len(), 46);
        assert_eq!(diff.unchanged_proposed_total.minor, 460_000);
        assert_eq!(diff.excluded.len(), 3);
        assert_eq!(diff.excluded_total.minor, 30_000);
        assert_eq!(diff.changed_lines.len(), 1);
        assert_eq!(diff.changed_lines[0].line_id, "line_12");
        assert_eq!(diff.changed_lines[0].kind, ProposalChangeKind::Modified);
        assert!(diff.changed_lines[0].returned_for_review);

        // Old approval hash is blocked with 409 conflict.
        let stale = OwnerActionCenter::guard_proposal_decision(
            &owner,
            &initial.revision_hash,
            &drifted,
            true,
        )
        .expect_err("stale revision must be rejected");
        assert_eq!(stale.status, 409);
        assert_eq!(stale.code, "aifina.studio.stale_proposal_revision");

        // Low-privilege role and AI actors are denied on view and decision.
        let low_view =
            OwnerActionCenter::preview_proposal(&owner, scope(2)?, initial_lines.clone(), false)
                .expect_err("missing view grant must be denied");
        assert_eq!(low_view.status, 403);
        let low_decide = OwnerActionCenter::guard_proposal_decision(
            &owner,
            &drifted.revision_hash,
            &drifted,
            false,
        )
        .expect_err("missing decision grant must be denied");
        assert_eq!(low_decide.status, 403);
        let other_org = ctx(9, ActorKind::Human);
        assert_eq!(
            OwnerActionCenter::guard_proposal_decision(
                &other_org,
                &drifted.revision_hash,
                &drifted,
                true,
            )
            .expect_err("cross-org decision must be denied")
            .status,
            403
        );
        let ai_actor = ctx(2, ActorKind::Ai);
        assert_eq!(
            OwnerActionCenter::guard_proposal_decision(
                &ai_actor,
                &drifted.revision_hash,
                &drifted,
                true,
            )
            .expect_err("AI decision must be denied")
            .code,
            "aifina.auth.ai_execution_forbidden"
        );

        // Retry on 46 unchanged lines + 3 exclusions, then review the 1 changed line separately.
        let mut batch_lines = diff.unchanged_proposed.clone();
        batch_lines.extend(diff.excluded.clone());
        let batch_46 = OwnerActionCenter::preview_proposal(&owner, scope(2)?, batch_lines, true)?;
        let gate_46 = OwnerActionCenter::guard_proposal_decision(
            &owner,
            &batch_46.revision_hash,
            &batch_46,
            true,
        )?;
        assert_eq!(gate_46.proposed_count, 46);
        assert_eq!(gate_46.proposed_total.minor, 460_000);
        assert_eq!(gate_46.excluded_count, 3);
        assert_eq!(gate_46.excluded_total.minor, 30_000);
        assert!(!gate_46.sends_money);

        let changed_after = diff.changed_lines[0]
            .after
            .clone()
            .expect("modified row carries updated snapshot");
        let single =
            OwnerActionCenter::preview_proposal(&owner, scope(2)?, vec![changed_after], true)?;
        let gate_1 = OwnerActionCenter::guard_proposal_decision(
            &owner,
            &single.revision_hash,
            &single,
            true,
        )?;
        assert_eq!(gate_1.proposed_count, 1);
        assert_eq!(gate_1.proposed_total.minor, 10_000);
        assert_eq!(gate_46.proposed_count + gate_1.proposed_count, 47);
        assert_eq!(
            gate_46.proposed_total.minor
                + gate_1.proposed_total.minor
                + gate_46.excluded_total.minor,
            500_000
        );
        Ok(())
    }

    #[test]
    fn proposal_preview_validates_boundaries_and_change_kinds() -> Result<(), ProblemDetails> {
        let owner = ctx(2, ActorKind::Human);
        let empty = OwnerActionCenter::preview_proposal(&owner, scope(2)?, Vec::new(), true)?;
        assert_eq!(empty.consequence.total_lines, 0);
        assert_eq!(empty.consequence.statement_total.minor, 0);

        let mut bad_period = scope(2)?;
        bad_period.period_from = BusinessDate::new(2026, 12, 31).map_err(invalid)?;
        bad_period.period_to = BusinessDate::new(2026, 12, 1).map_err(invalid)?;
        assert!(OwnerActionCenter::preview_proposal(&owner, bad_period, Vec::new(), true).is_err());

        let mut empty_basis = scope(2)?;
        empty_basis.basis_ref = "  ".into();
        assert!(
            OwnerActionCenter::preview_proposal(&owner, empty_basis, Vec::new(), true).is_err()
        );

        let line = |id: &str, minor, currency, status, category: &str| ProposalLine {
            line_id: id.into(),
            category_key: category.into(),
            amount: WireMoney::new(minor, currency),
            status,
            reason: None,
        };
        let dup = vec![
            line(
                "dup",
                100,
                CurrencyCode::RUB,
                ProposalLineStatus::Proposed,
                "cat",
            ),
            line(
                "dup",
                200,
                CurrencyCode::RUB,
                ProposalLineStatus::Proposed,
                "cat",
            ),
        ];
        assert!(OwnerActionCenter::preview_proposal(&owner, scope(2)?, dup, true).is_err());
        let mixed = vec![line(
            "eur",
            100,
            CurrencyCode::EUR,
            ProposalLineStatus::Proposed,
            "cat",
        )];
        assert!(OwnerActionCenter::preview_proposal(&owner, scope(2)?, mixed, true).is_err());
        let neg = vec![line(
            "neg",
            -1,
            CurrencyCode::RUB,
            ProposalLineStatus::Proposed,
            "cat",
        )];
        assert!(OwnerActionCenter::preview_proposal(&owner, scope(2)?, neg, true).is_err());
        let overflow = vec![
            line(
                "a",
                i64::MAX,
                CurrencyCode::RUB,
                ProposalLineStatus::Proposed,
                "cat",
            ),
            line(
                "b",
                1,
                CurrencyCode::RUB,
                ProposalLineStatus::Proposed,
                "cat",
            ),
        ];
        assert!(OwnerActionCenter::preview_proposal(&owner, scope(2)?, overflow, true).is_err());
        let blank_cat = vec![line(
            "b",
            100,
            CurrencyCode::RUB,
            ProposalLineStatus::Proposed,
            "",
        )];
        assert!(OwnerActionCenter::preview_proposal(&owner, scope(2)?, blank_cat, true).is_err());

        let prev = OwnerActionCenter::preview_proposal(
            &owner,
            scope(2)?,
            vec![
                line(
                    "r",
                    100,
                    CurrencyCode::RUB,
                    ProposalLineStatus::Proposed,
                    "cat",
                ),
                line(
                    "s",
                    100,
                    CurrencyCode::RUB,
                    ProposalLineStatus::Proposed,
                    "cat",
                ),
            ],
            true,
        )?;
        let curr = OwnerActionCenter::preview_proposal(
            &owner,
            scope(2)?,
            vec![
                line(
                    "a",
                    100,
                    CurrencyCode::RUB,
                    ProposalLineStatus::Excluded,
                    "",
                ),
                line(
                    "s",
                    100,
                    CurrencyCode::RUB,
                    ProposalLineStatus::Excluded,
                    "",
                ),
            ],
            true,
        )?;
        let diff = OwnerActionCenter::compare_proposal_revisions(&prev, &curr)?;
        let kinds: BTreeMap<_, _> = diff
            .changed_lines
            .iter()
            .map(|c| (c.line_id.as_str(), c.kind))
            .collect();
        assert_eq!(kinds.get("a"), Some(&ProposalChangeKind::Added));
        assert_eq!(kinds.get("r"), Some(&ProposalChangeKind::Removed));
        assert_eq!(kinds.get("s"), Some(&ProposalChangeKind::StatusChanged));
        let other = OwnerActionCenter::preview_proposal(
            &ctx(9, ActorKind::Human),
            scope(9)?,
            Vec::new(),
            true,
        )?;
        assert!(OwnerActionCenter::compare_proposal_revisions(&prev, &other).is_err());
        Ok(())
    }

    fn base_cockpit_input(
        snapshot_id: Option<&str>,
        first_deficit: Option<(i8, i64)>,
        minimum: Option<(i8, i64)>,
        comparison: OwnerComparisonInput,
    ) -> Result<OwnerCockpitInput, ProblemDetails> {
        let day = |d| BusinessDate::new(2026, 12, d).map_err(invalid);
        let rub = |m| WireMoney::new(m, CurrencyCode::RUB);
        Ok(OwnerCockpitInput {
            org_id: OrgId::from_parts(1, 0, 10),
            as_of_day: day(21)?,
            horizon_days: 30,
            period_from: day(21)?,
            period_to: BusinessDate::new(2027, 1, 20).map_err(invalid)?,
            currency: CurrencyCode::RUB,
            snapshot_id: snapshot_id.map(str::to_owned),
            permissions_version: Some("p7".into()),
            snapshot_unavailable: false,
            scope_restricted: false,
            free_cash: rub(42_000_000),
            tax_reserve: rub(18_000_000),
            tax_reserve_short: false,
            profit_mtd: rub(15_000_000),
            forecast_minimum: rub(-12_000_000),
            overdue_receivables: rub(0),
            accounting_red: false,
            first_deficit: first_deficit
                .map(|(d, m)| {
                    Ok::<_, ProblemDetails>(SignalDatedAmount {
                        day: day(d)?,
                        balance: rub(m),
                    })
                })
                .transpose()?,
            minimum: minimum
                .map(|(d, m)| {
                    Ok::<_, ProblemDetails>(SignalDatedAmount {
                        day: day(d)?,
                        balance: rub(m),
                    })
                })
                .transpose()?,
            // Intentionally misleading narrative date to prove targets never parse text.
            narrative_ru: "Условный текст с неверной датой 15 января.".into(),
            comparison,
        })
    }

    fn signal_data<'a>(shell: &'a CompiledShell, id: &str) -> &'a AxfSignalData {
        match shell.bindings.get(id) {
            Some(AxfBinding::AxfSignalData(sig)) => sig,
            _ => panic!("missing AxfSignalData for {id}"),
        }
    }

    #[test]
    fn cockpit_separates_first_deficit_and_minimum_targets_e21() -> Result<(), ProblemDetails> {
        let compiler = AxfCompiler {
            persona: ShellPersona::Owner,
            eligible: &|_| true,
            pdp: &|_| true,
            in_budget: &|_| true,
        };
        let org = OrgId::from_parts(1, 0, 10);
        let prior_day = BusinessDate::new(2026, 12, 14).map_err(invalid)?;
        let rub = |m| WireMoney::new(m, CurrencyCode::RUB);
        let comparison = OwnerComparisonInput::Available {
            prior_day,
            measures: OwnerMeasures {
                free_cash: rub(48_500_000),
                tax_reserve: rub(18_000_000),
                profit_mtd: rub(14_000_000),
                forecast_minimum: rub(-10_000_000),
                overdue_receivables: rub(0),
            },
        };

        // s7 (E7): same minimum -120 000 on 28 Dec, first deficit -20 000 on 26 Dec.
        let s7_in = base_cockpit_input(
            Some("s7"),
            Some((26, -2_000_000)),
            Some((28, -12_000_000)),
            comparison,
        )?;
        let s7 = owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &s7_in)?;
        let s7_min = signal_data(&s7, "forecast_minimum");
        let s7_details = s7_min.details.as_deref().expect("s7 details");
        let s7_targets = s7_details
            .action_targets
            .as_ref()
            .expect("s7 action targets");
        let fg7 = s7_targets.first_gap.as_ref().expect("s7 first gap action");
        let mn7 = s7_targets.minimum.as_ref().expect("s7 minimum action");
        assert_eq!(fg7.snapshot_id, "s7");
        assert_eq!(mn7.snapshot_id, "s7");
        assert_eq!(fg7.day, BusinessDate::new(2026, 12, 26).map_err(invalid)?);
        assert_eq!(fg7.label, "Показать платежи на 26 декабря");
        assert_eq!(mn7.day, BusinessDate::new(2026, 12, 28).map_err(invalid)?);
        assert_eq!(mn7.label, "Показать платежи на 28 декабря");
        assert_eq!(fg7.permissions_version.as_deref(), Some("p7"));
        assert_eq!(mn7.permissions_version.as_deref(), Some("p7"));
        assert!(fg7.is_first_gap && !mn7.is_first_gap);
        assert_eq!(s7_details.first_gap.unwrap().balance, rub(-2_000_000));
        assert_eq!(s7_details.minimum.unwrap().balance, rub(-12_000_000));

        // E10 single-metric delta: 420 000 vs 485 000 = -65 000 RUB only for free_cash.
        let s7_free = signal_data(&s7, "free_cash")
            .details
            .as_deref()
            .expect("free_cash details");
        assert_eq!(
            s7_free.comparison_state,
            Some(SignalComparisonState::Available {
                day: prior_day,
                value: rub(48_500_000),
                delta: rub(-6_500_000),
            })
        );

        // s8 (E6): same minimum -120 000 on 28 Dec, first deficit ALSO 28 Dec.
        let s8_in = base_cockpit_input(
            Some("s8"),
            Some((28, -12_000_000)),
            Some((28, -12_000_000)),
            comparison,
        )?;
        let s8 = owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &s8_in)?;
        let s8_targets = signal_data(&s8, "forecast_minimum")
            .details
            .as_deref()
            .expect("s8 details")
            .action_targets
            .as_ref()
            .expect("s8 action targets");
        let fg8 = s8_targets.first_gap.as_ref().expect("s8 first gap action");
        let mn8 = s8_targets.minimum.as_ref().expect("s8 minimum action");
        assert_eq!(fg8.snapshot_id, "s8");
        assert_eq!(mn8.snapshot_id, "s8");
        assert_eq!(fg8.day, mn8.day);
        assert_eq!(fg8.label, "Показать платежи на 28 декабря");
        assert_eq!(mn8.label, "Показать платежи на 28 декабря");

        // Unavailable snapshot (s7 missing): stop drilldown without substituting s8.
        let mut missing_s7 = s7_in.clone();
        missing_s7.snapshot_unavailable = true;
        let halted =
            owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &missing_s7)?;
        let halted_min = signal_data(&halted, "forecast_minimum")
            .details
            .as_deref()
            .expect("halted details");
        assert_eq!(halted_min.state, Some(SignalState::Unavailable));
        assert!(halted_min.action_targets.is_none());
        assert!(halted_min.snapshot_id.is_none());

        // Missing snapshot version (live unlinked): no action targets emitted.
        let mut no_ver = s7_in;
        no_ver.snapshot_id = None;
        let unlinked =
            owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &no_ver)?;
        let unlinked_min = signal_data(&unlinked, "forecast_minimum")
            .details
            .as_deref()
            .expect("unlinked details");
        assert!(unlinked_min.action_targets.is_none());
        assert!(unlinked_min.snapshot_id.is_none());
        Ok(())
    }

    #[test]
    fn cockpit_handles_comparison_currency_role_and_profile_guards_e10()
    -> Result<(), ProblemDetails> {
        let org = OrgId::from_parts(1, 0, 10);
        let compiler = AxfCompiler {
            persona: ShellPersona::Owner,
            eligible: &|_| true,
            pdp: &|_| true,
            in_budget: &|_| true,
        };

        // Disabled comparison: no fake zero, explicit reason on wire.
        let disabled_in = base_cockpit_input(
            Some("s7"),
            Some((26, -2_000_000)),
            Some((28, -12_000_000)),
            OwnerComparisonInput::Disabled {
                reason: "comparison_disabled",
            },
        )?;
        let disabled =
            owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &disabled_in)?;
        let sig = signal_data(&disabled, "free_cash");
        let sig_details = sig.details.as_deref().expect("free_cash details");
        assert!(sig.comparison.is_none());
        assert_eq!(sig_details.state, Some(SignalState::MissingComparison));
        assert_eq!(
            sig_details.comparison_state,
            Some(SignalComparisonState::Disabled {
                reason: "comparison_disabled"
            })
        );
        let wire = serde_json::to_value(sig).map_err(invalid)?;
        assert!(wire.get("comparison").is_none());
        assert_eq!(wire["comparisonState"]["status"], "disabled");

        // Adding EUR comparison to RUB current fails closed (never sums currencies).
        let mut eur_in = disabled_in.clone();
        eur_in.comparison = OwnerComparisonInput::Available {
            prior_day: BusinessDate::new(2026, 12, 14).map_err(invalid)?,
            measures: OwnerMeasures {
                free_cash: WireMoney::new(48_500_000, CurrencyCode::EUR),
                tax_reserve: WireMoney::new(18_000_000, CurrencyCode::RUB),
                profit_mtd: WireMoney::new(14_000_000, CurrencyCode::RUB),
                forecast_minimum: WireMoney::new(-10_000_000, CurrencyCode::RUB),
                overdue_receivables: WireMoney::new(0, CurrencyCode::RUB),
            },
        };
        assert!(
            owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &eur_in).is_err()
        );

        // Restricted direction and hidden PDP node leak no hidden values or comparison sums.
        let mut restricted_in = disabled_in.clone();
        restricted_in.scope_restricted = true;
        restricted_in.comparison = OwnerComparisonInput::Unavailable {
            reason: "scope_restricted",
        };
        let restricted_compiler = AxfCompiler {
            persona: ShellPersona::Owner,
            eligible: &|_| true,
            pdp: &|id| id != "tax_reserve" && id != "tax_reserve_card",
            in_budget: &|_| true,
        };
        let restricted = owner_cockpit_for_profile(
            &restricted_compiler,
            &org,
            Some("signal_targets.v2"),
            &restricted_in,
        )?;
        assert!(!restricted.bindings.contains_key("tax_reserve"));
        assert!(!restricted.bindings.contains_key("narrative"));
        let restricted_wire = serde_json::to_string(&restricted).map_err(invalid)?;
        assert!(!restricted_wire.contains("18000000"));
        assert_eq!(
            signal_data(&restricted, "free_cash")
                .details
                .as_deref()
                .expect("restricted details")
                .state,
            Some(SignalState::Restricted)
        );

        // Unknown/unsupported profile preserves compatible read without new action targets.
        let fallback =
            owner_cockpit_for_profile(&compiler, &org, Some("unknown.profile.v99"), &disabled_in)?;
        let fb_min = signal_data(&fallback, "forecast_minimum");
        assert!(fb_min.details.is_none());
        assert!(fb_min.comparison.is_none());
        let fb_wire = serde_json::to_string(&fallback).map_err(invalid)?;
        assert!(!fb_wire.contains("open_first_gap"));
        assert!(!fb_wire.contains("open_minimum"));
        assert!(!fb_wire.contains("cash.open_due"));

        // Invalid period / target date outside period / legacy call path.
        let mut bad_period = disabled_in.clone();
        bad_period.period_to = BusinessDate::new(2026, 12, 20).map_err(invalid)?;
        assert!(
            owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &bad_period)
                .is_err()
        );
        let mut out_of_window = disabled_in.clone();
        out_of_window.first_deficit = Some(SignalDatedAmount {
            day: BusinessDate::new(2027, 2, 1).map_err(invalid)?,
            balance: WireMoney::new(-2_000_000, CurrencyCode::RUB),
        });
        assert!(
            owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &out_of_window)
                .is_err()
        );
        let legacy = owner_cockpit_for_profile(&compiler, &org, Some("legacy.v1"), &disabled_in)?;
        assert!(signal_data(&legacy, "forecast_minimum").details.is_none());
        Ok(())
    }
}
