//! Read-only proposal revision preview, diff and integrity-verified decision gate.
use super::invalid;
use aifina_core::{
    ActorKind, BusinessDate, CurrencyCode, OrgId, ProblemDetails, TenantCtx, WireMoney,
    jcs_sha256_hex,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// View permission matching the live `aifina-authz` ability catalog.
pub const PROPOSAL_VIEW_PERMISSION: &str = "bank.statement.read";
/// Separate decision permission matching the live `aifina-authz` ability catalog.
pub const PROPOSAL_DECISION_PERMISSION: &str = "bank.draft.push_signed";

/// Status of one statement row inside a read-only proposal revision preview.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProposalLineStatus {
    /// Row has an unambiguous category proposal and enters the proposed total.
    Proposed,
    /// Row requires manual review and is kept outside the proposed total.
    Excluded,
}

/// One row of a read-only proposal preview shared with the downstream review screen.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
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
///
/// Fields are intentionally private and `Deserialize` is omitted so external callers
/// cannot mutate rows/totals or forge a stale `revision_hash`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalPreview {
    scope: ProposalScope,
    revision_hash: String,
    proposed: Vec<ProposalLine>,
    excluded: Vec<ProposalLine>,
    consequence: ProposalConsequence,
    view_only: bool,
    decision_permission: &'static str,
}

impl ProposalPreview {
    /// Organization, period, basis and currency preserved through navigation.
    pub fn scope(&self) -> &ProposalScope {
        &self.scope
    }
    /// Canonical RFC 8785 JCS SHA-256 fingerprint of the scope and sorted rows.
    pub fn revision_hash(&self) -> &str {
        &self.revision_hash
    }
    /// Rows with unambiguous proposals, sorted by `line_id`.
    pub fn proposed(&self) -> &[ProposalLine] {
        &self.proposed
    }
    /// Excluded rows kept visible outside the proposed total, sorted by `line_id`.
    pub fn excluded(&self) -> &[ProposalLine] {
        &self.excluded
    }
    /// Expected impact summary.
    pub fn consequence(&self) -> &ProposalConsequence {
        &self.consequence
    }
    /// Explicitly marks this contract as view-only (no payment execution).
    pub fn view_only(&self) -> bool {
        self.view_only
    }
    /// Separate permission required to approve a revised composition.
    pub fn decision_permission(&self) -> &'static str {
        self.decision_permission
    }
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

fn stale_revision(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.studio.stale_proposal_revision", detail).with_status(409)
}

fn validate_scope(scope: &ProposalScope) -> Result<(), ProblemDetails> {
    if scope.period_from > scope.period_to || scope.basis_ref.trim().is_empty() {
        return Err(invalid("Invalid proposal period or empty basis reference"));
    }
    Ok(())
}

fn validate_line(line: &ProposalLine, currency: CurrencyCode) -> Result<(), ProblemDetails> {
    if line.line_id.trim().is_empty() {
        return Err(invalid("Empty proposal line identifier"));
    }
    let minor = line.amount.minor_in(currency).map_err(invalid)?;
    if minor < 0 {
        return Err(invalid("Negative proposal line amount"));
    }
    if line.status == ProposalLineStatus::Proposed && line.category_key.trim().is_empty() {
        return Err(invalid("Proposed line requires a non-empty category"));
    }
    Ok(())
}

fn build_consequence(
    scope: &ProposalScope,
    proposed: &[ProposalLine],
    excluded: &[ProposalLine],
) -> Result<ProposalConsequence, ProblemDetails> {
    let proposed_total = sum_lines(proposed, scope.currency)?;
    let excluded_total = sum_lines(excluded, scope.currency)?;
    let statement_minor = proposed_total
        .minor
        .checked_add(excluded_total.minor)
        .ok_or_else(|| invalid("Statement total overflows i64"))?;
    Ok(ProposalConsequence {
        total_lines: proposed.len() + excluded.len(),
        proposed_count: proposed.len(),
        excluded_count: excluded.len(),
        proposed_total,
        excluded_total,
        statement_total: WireMoney::new(statement_minor, scope.currency),
        sends_money: false,
        creates_drafts: false,
        creates_postings: false,
    })
}

fn compute_revision_hash(
    scope: &ProposalScope,
    proposed: &[ProposalLine],
    excluded: &[ProposalLine],
) -> Result<String, ProblemDetails> {
    jcs_sha256_hex(&(scope, proposed, excluded)).map_err(invalid)
}

/// Recompute invariants, totals and canonical JCS SHA-256 directly from the live rows.
/// Rejects any snapshot whose composition or totals drifted from its stored hash.
pub(crate) fn verify_proposal_integrity(
    preview: &ProposalPreview,
) -> Result<String, ProblemDetails> {
    validate_scope(&preview.scope)?;
    if !preview.view_only || preview.decision_permission != PROPOSAL_DECISION_PERMISSION {
        return Err(stale_revision(
            "Proposal preview contract flags are invalid; re-read from source",
        ));
    }
    let mut seen = BTreeMap::new();
    let mut prev_id: Option<&str> = None;
    for line in &preview.proposed {
        validate_line(line, preview.scope.currency)?;
        if line.status != ProposalLineStatus::Proposed {
            return Err(stale_revision("Non-proposed line inside proposed set"));
        }
        if prev_id.is_some_and(|p| p >= line.line_id.as_str()) {
            return Err(stale_revision(
                "Proposal rows are unsorted or duplicated; re-read from source",
            ));
        }
        prev_id = Some(line.line_id.as_str());
        seen.insert(line.line_id.as_str(), ());
    }
    let mut prev_excl_id: Option<&str> = None;
    for line in &preview.excluded {
        validate_line(line, preview.scope.currency)?;
        if line.status != ProposalLineStatus::Excluded {
            return Err(stale_revision("Non-excluded line inside excluded set"));
        }
        if prev_excl_id.is_some_and(|p| p >= line.line_id.as_str())
            || seen.contains_key(line.line_id.as_str())
        {
            return Err(stale_revision(
                "Excluded rows are unsorted or duplicated; re-read from source",
            ));
        }
        prev_excl_id = Some(line.line_id.as_str());
    }
    let recomputed = build_consequence(&preview.scope, &preview.proposed, &preview.excluded)?;
    if recomputed != preview.consequence {
        return Err(stale_revision(
            "Proposal totals do not match current row composition; re-review is required",
        ));
    }
    let recomputed_hash =
        compute_revision_hash(&preview.scope, &preview.proposed, &preview.excluded)?;
    if recomputed_hash != preview.revision_hash {
        return Err(stale_revision(
            "Proposal composition changed without updating revision hash; re-review is required",
        ));
    }
    Ok(recomputed_hash)
}

pub(crate) fn preview_proposal_impl(
    ctx: &TenantCtx,
    scope: ProposalScope,
    lines: Vec<ProposalLine>,
    can_view: bool,
) -> Result<ProposalPreview, ProblemDetails> {
    if !can_view || ctx.org_id != scope.org_id {
        return Err(denied("Proposal view permission or organization mismatch"));
    }
    validate_scope(&scope)?;
    let mut by_id = BTreeMap::new();
    for line in lines {
        validate_line(&line, scope.currency)?;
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
    let consequence = build_consequence(&scope, &proposed, &excluded)?;
    let revision_hash = compute_revision_hash(&scope, &proposed, &excluded)?;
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

pub(crate) fn compare_proposal_revisions_impl(
    previous: &ProposalPreview,
    current: &ProposalPreview,
) -> Result<ProposalRevisionDiff, ProblemDetails> {
    let prev_hash = verify_proposal_integrity(previous)?;
    let curr_hash = verify_proposal_integrity(current)?;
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
    let changed = prev_hash != curr_hash || !changed_lines.is_empty();
    Ok(ProposalRevisionDiff {
        scope: current.scope.clone(),
        previous_revision_hash: prev_hash,
        current_revision_hash: curr_hash,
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

pub(crate) fn guard_proposal_decision_impl(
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
    let recomputed_hash = verify_proposal_integrity(current)?;
    if expected_revision_hash.trim().is_empty() || expected_revision_hash != recomputed_hash {
        return Err(stale_revision(
            "Proposal composition changed since preview; re-review is required",
        ));
    }
    Ok(ProposalDecisionGate {
        scope: current.scope.clone(),
        revision_hash: recomputed_hash,
        proposed_count: current.consequence.proposed_count,
        proposed_total: current.consequence.proposed_total,
        excluded_count: current.consequence.excluded_count,
        excluded_total: current.consequence.excluded_total,
        sends_money: false,
    })
}

pub(crate) fn guard_proposal_decision_from_source_impl(
    ctx: &TenantCtx,
    expected_revision_hash: &str,
    scope: ProposalScope,
    current_lines: Vec<ProposalLine>,
    can_decide: bool,
) -> Result<ProposalDecisionGate, ProblemDetails> {
    if ctx.actor_kind != ActorKind::Human {
        return Err(ProblemDetails::from_code(
            "aifina.auth.ai_execution_forbidden",
            "Human decision is required for a proposal revision",
        )
        .with_status(403));
    }
    if !can_decide || ctx.org_id != scope.org_id {
        return Err(denied("Separate proposal decision permission is required"));
    }
    let fresh = preview_proposal_impl(ctx, scope, current_lines, true)?;
    guard_proposal_decision_impl(ctx, expected_revision_hash, &fresh, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::personas::owner_cockpit_schema::OwnerActionCenter;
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
        assert_eq!(initial.revision_hash(), reordered.revision_hash());
        assert_eq!(initial.consequence().total_lines, 50);
        assert_eq!(initial.consequence().proposed_count, 47);
        assert_eq!(initial.consequence().excluded_count, 3);
        assert_eq!(initial.consequence().proposed_total.minor, 470_000);
        assert_eq!(initial.consequence().excluded_total.minor, 30_000);
        assert_eq!(initial.consequence().statement_total.minor, 500_000);
        assert!(initial.view_only());
        assert!(!initial.consequence().sends_money);
        assert!(!initial.consequence().creates_drafts);
        assert!(!initial.consequence().creates_postings);
        assert_eq!(initial.decision_permission(), PROPOSAL_DECISION_PERMISSION);
        let wire = serde_json::to_value(&initial).map_err(invalid)?;
        assert_eq!(wire["consequence"]["proposedTotal"]["minor"], "470000");
        assert_eq!(wire["consequence"]["excludedTotal"]["minor"], "30000");

        let mut drifted_lines = initial_lines.clone();
        drifted_lines[11].category_key = "expense.travel".into();
        let drifted =
            OwnerActionCenter::preview_proposal(&owner, scope(2)?, drifted_lines.clone(), true)?;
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

        let stale = OwnerActionCenter::guard_proposal_decision(
            &owner,
            initial.revision_hash(),
            &drifted,
            true,
        )
        .expect_err("stale revision must be rejected");
        assert_eq!(stale.status, 409);
        assert_eq!(stale.code, "aifina.studio.stale_proposal_revision");

        let stale_from_source = OwnerActionCenter::guard_proposal_decision_from_source(
            &owner,
            initial.revision_hash(),
            scope(2)?,
            drifted_lines,
            true,
        )
        .expect_err("stale revision against fresh source must be rejected");
        assert_eq!(stale_from_source.status, 409);

        let low_view =
            OwnerActionCenter::preview_proposal(&owner, scope(2)?, initial_lines.clone(), false)
                .expect_err("missing view grant must be denied");
        assert_eq!(low_view.status, 403);
        let low_decide = OwnerActionCenter::guard_proposal_decision(
            &owner,
            drifted.revision_hash(),
            &drifted,
            false,
        )
        .expect_err("missing decision grant must be denied");
        assert_eq!(low_decide.status, 403);
        let other_org = ctx(9, ActorKind::Human);
        assert_eq!(
            OwnerActionCenter::guard_proposal_decision(
                &other_org,
                drifted.revision_hash(),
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
                drifted.revision_hash(),
                &drifted,
                true,
            )
            .expect_err("AI decision must be denied")
            .code,
            "aifina.auth.ai_execution_forbidden"
        );

        let mut batch_lines = diff.unchanged_proposed.clone();
        batch_lines.extend(diff.excluded.clone());
        let batch_46 = OwnerActionCenter::preview_proposal(&owner, scope(2)?, batch_lines, true)?;
        let gate_46 = OwnerActionCenter::guard_proposal_decision(
            &owner,
            batch_46.revision_hash(),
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
            single.revision_hash(),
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
    fn proposal_integrity_rejects_tampered_row_or_totals_with_stale_hash()
    -> Result<(), ProblemDetails> {
        let owner = ctx(2, ActorKind::Human);
        let initial =
            OwnerActionCenter::preview_proposal(&owner, scope(2)?, statement_lines(), true)?;
        let old_hash = initial.revision_hash().to_owned();

        // Tamper with a row category without updating revision_hash.
        let mut tampered_row = initial.clone();
        tampered_row.proposed[11].category_key = "expense.travel".into();
        let diff_err = OwnerActionCenter::compare_proposal_revisions(&initial, &tampered_row)
            .expect_err("tampered row must fail revision diff");
        assert_eq!(diff_err.status, 409);
        assert_eq!(diff_err.code, "aifina.studio.stale_proposal_revision");
        let gate_err =
            OwnerActionCenter::guard_proposal_decision(&owner, &old_hash, &tampered_row, true)
                .expect_err("tampered row must fail decision gate even with matching old hash");
        assert_eq!(gate_err.status, 409);
        assert_eq!(gate_err.code, "aifina.studio.stale_proposal_revision");

        // Tamper with cached totals without updating revision_hash.
        let mut tampered_total = initial.clone();
        tampered_total.consequence.proposed_total = WireMoney::new(460_000, CurrencyCode::RUB);
        let total_diff_err =
            OwnerActionCenter::compare_proposal_revisions(&initial, &tampered_total)
                .expect_err("tampered totals must fail revision diff");
        assert_eq!(total_diff_err.status, 409);
        let total_gate_err =
            OwnerActionCenter::guard_proposal_decision(&owner, &old_hash, &tampered_total, true)
                .expect_err("tampered totals must fail decision gate");
        assert_eq!(total_gate_err.status, 409);

        // Tampered previous snapshot is also rejected.
        let prev_err = OwnerActionCenter::compare_proposal_revisions(&tampered_row, &initial)
            .expect_err("tampered previous snapshot must be rejected");
        assert_eq!(prev_err.status, 409);
        Ok(())
    }

    #[test]
    fn proposal_preview_validates_boundaries_and_change_kinds() -> Result<(), ProblemDetails> {
        let owner = ctx(2, ActorKind::Human);
        let empty = OwnerActionCenter::preview_proposal(&owner, scope(2)?, Vec::new(), true)?;
        assert_eq!(empty.consequence().total_lines, 0);
        assert_eq!(empty.consequence().statement_total.minor, 0);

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
}
