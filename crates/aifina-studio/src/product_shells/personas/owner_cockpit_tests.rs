//! Regression tests for owner proposals and L08b cockpit actions, periods, auth, and recovery.
use super::*;
#[path = "owner_cockpit_tests_profile.rs"]
mod profile_tests;

use aifina_core::{ActorId, ActorKind, CommandReceiptId, SessionId, TenantCtx, TenantId};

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
    assert_eq!(initial.consequence.proposed_total.minor, 470_000);
    assert_eq!(initial.consequence.excluded_total.minor, 30_000);
    assert!(initial.view_only && !initial.consequence.sends_money);

    let mut drifted_lines = initial_lines.clone();
    drifted_lines[11].category_key = "expense.travel".into();
    let drifted = OwnerActionCenter::preview_proposal(&owner, scope(2)?, drifted_lines, true)?;
    let diff = OwnerActionCenter::compare_proposal_revisions(&initial, &drifted)?;
    assert!(diff.changed && diff.requires_reapproval && diff.unchanged_proposed.len() == 46);
    assert_eq!(diff.changed_lines[0].line_id, "line_12");
    assert_eq!(
        OwnerActionCenter::guard_proposal_decision(&owner, &initial.revision_hash, &drifted, true,)
            .expect_err("stale revision")
            .status,
        409
    );
    assert_eq!(
        OwnerActionCenter::guard_proposal_decision(
            &ctx(2, ActorKind::Ai),
            &drifted.revision_hash,
            &drifted,
            true,
        )
        .expect_err("AI denied")
        .code,
        "aifina.auth.ai_execution_forbidden"
    );
    Ok(())
}

#[test]
fn proposal_preview_validates_boundaries_and_change_kinds() -> Result<(), ProblemDetails> {
    let owner = ctx(2, ActorKind::Human);
    let empty = OwnerActionCenter::preview_proposal(&owner, scope(2)?, Vec::new(), true)?;
    assert_eq!(empty.consequence.total_lines, 0);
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
    let other = OwnerActionCenter::preview_proposal(
        &ctx(9, ActorKind::Human),
        scope(9)?,
        Vec::new(),
        true,
    )?;
    assert!(OwnerActionCenter::compare_proposal_revisions(&empty, &other).is_err());
    Ok(())
}
