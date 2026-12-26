//! Read-only proposal revision preview, diffing, and human-confirmed decision gates.
use crate::axf_compiler::invalid;
use aifina_core::{
    ActorKind, BusinessDate, CurrencyCode, OrgId, PaymentId, ProblemDetails, TenantCtx, WireMoney,
    jcs_sha256_hex,
};
use aifina_ports::{CommandEnvelope, HumanActorProof};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;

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
