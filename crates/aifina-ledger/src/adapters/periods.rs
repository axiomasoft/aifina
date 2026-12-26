//! Authorization and typed CQRS dispatch for period lock transitions and statutory routing.
pub mod storage;

use crate::{
    application::periods::{
        cost_adjustment::{post_cost_adjustment, record_lot_lineage},
        late_posting_by_decision::{
            LateDocumentPostingOutcome, PostLateDocumentByDecisionCommand,
            post_late_document_with_decision,
        },
        policy_commands::{link_amended_snapshot, pin_policy, record_fiscal_tax_state},
        statutory_posting::post_late_document,
        vat_adjustment::{post_isf_correction, post_ukd_adjustment, record_buyer_consent},
    },
    domain::{
        journal::invalid,
        periods::late_date_decision::{
            LATE_DOC_POST_BY_DECISION_CMD, LateDateDecisionPermissions, LateDateDecisionRefusal,
        },
    },
    ports::periods::{LateDocumentDecisionRepository, PeriodRoutingRepository},
};
use aifina_core::{ActorKind, ProblemDetails, TenantCtx, canonicalize_jcs_string};

/// Resolve the run, book, fiscal month and entry ID of each emission requiring close-run admission.
pub fn close_run_entries(
    group: &crate::domain::journal::sealed::SealedGroup,
) -> impl Iterator<Item = (&str, &'static str, String, &str)> {
    group
        .posting
        .entries
        .iter()
        .zip(&group.identities)
        .filter_map(|(entry, identity)| {
            let run = identity.close_run_id.as_ref()?;
            let date = entry
                .occurred_on
                .unwrap_or(group.posting.occurred_on)
                .inner();
            let month = format!("{:04}-{:02}", date.year(), date.month());
            Some((
                run.as_str(),
                entry.book_code.as_str(),
                month,
                identity.id.as_str(),
            ))
        })
}

/// Command identifier used by both hosts for soft-closed posting override.
pub const SOFT_POST: &str = "ledger.post_soft_closed";

/// Admit privileged human personas from the authenticated context for soft-closed override.
pub fn authorize_override(ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    if ctx.actor_kind == ActorKind::Human
        && matches!(
            ctx.active_role_id
                .strip_prefix("builtin.")
                .unwrap_or(&ctx.active_role_id),
            "chief_accountant" | "cfo"
        )
    {
        Ok(())
    } else {
        Err(ProblemDetails::from_code(
            "aifina.ledger.period_soft_closed_redirect",
            "an authorized human must provide a reason or select an open period",
        )
        .with_status(403))
    }
}

/// Admit privileged human personas to record a separate `D1` late-date decision.
///
/// Kept separate from [`authorize_override`] and posting capabilities so revoking date-decision
/// access blocks confirmation and hands the basis off to the methodologist.
pub fn authorize_date_decision(
    ctx: &TenantCtx,
    has_decide_ability: bool,
) -> Result<(), ProblemDetails> {
    if ctx.actor_kind == ActorKind::Human
        && has_decide_ability
        && matches!(
            ctx.active_role_id
                .strip_prefix("builtin.")
                .unwrap_or(&ctx.active_role_id),
            "chief_accountant" | "cfo" | "owner" | "standalone_owner"
        )
    {
        Ok(())
    } else {
        Err(ProblemDetails::from_code(
            "aifina.ledger.date_decision_permission_denied",
            "date-decision authority required; escalate basis to methodologist",
        )
        .with_status(403))
    }
}

/// Admit privileged human personas to post a late document by explicit `D1` decision reference.
pub use crate::domain::periods::late_posting_receipt::authorize_late_posting;

/// Separate authorization capability lookup for `D1` date-decision commands.
pub fn date_decision_ability(key: &str) -> Option<&'static str> {
    match key {
        crate::domain::periods::late_date_decision::LATE_DATE_DECISION_CMD => {
            Some("ledger.period.decide_date")
        }
        _ => None,
    }
}

/// Separate authorization capability lookup for `v2` decision-bound late-document posting.
pub fn late_posting_by_decision_ability(key: &str) -> Option<&'static str> {
    match key {
        LATE_DOC_POST_BY_DECISION_CMD => Some("ledger.entry.post"),
        _ => None,
    }
}

/// Lock-transition commands handled directly by the period lock adapter.
pub fn lock_ability(key: &str) -> Option<&'static str> {
    match key {
        "ledger.period.soft_close" => Some("ledger.period.soft_close"),
        "ledger.period.hard_close"
        | "ledger.period.seal_bfo"
        | "ledger.period.approve_reopen"
        | "ledger.period.reopen"
        | "ledger.period.file_tax_period" => Some("ledger.period.hard_seal"),
        _ => None,
    }
}

/// Statutory routing, VAT adjustment, and delta-costing commands returning structured receipts.
pub fn routing_ability(key: &str) -> Option<&'static str> {
    match key {
        "ledger.period.pin_policy"
        | "ledger.period.record_fiscal_tax_state"
        | "ledger.period.post_late_document"
        | "ledger.period.link_amended_snapshot"
        | "ledger.vat.record_buyer_consent"
        | "ledger.vat.post_ukd_adjustment"
        | "ledger.vat.post_isf_correction"
        | "ledger.stock.record_lot_lineage"
        | "ledger.period.post_cost_adjustment" => Some("ledger.entry.post"),
        _ => None,
    }
}

/// Combined authorization capability lookup for all period commands.
pub fn ability(key: &str) -> Option<&'static str> {
    lock_ability(key)
        .or_else(|| routing_ability(key))
        .or_else(|| date_decision_ability(key))
        .or_else(|| late_posting_by_decision_ability(key))
}

/// Dispatch a statutory routing, VAT adjustment, or cost-adjustment command in the active TX.
pub async fn dispatch_routing<R: PeriodRoutingRepository>(
    repo: &mut R,
    key: &str,
    payload: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    fn parse<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, ProblemDetails> {
        serde_json::from_str(raw).map_err(invalid)
    }
    fn jcs<T: serde::Serialize>(v: &T) -> Result<String, ProblemDetails> {
        canonicalize_jcs_string(v).map_err(invalid)
    }
    match key {
        "ledger.period.pin_policy" => Ok(Some(pin_policy(repo, parse(payload)?, now_ms).await?)),
        "ledger.period.record_fiscal_tax_state" => Ok(Some(
            record_fiscal_tax_state(repo, parse(payload)?, now_ms).await?,
        )),
        "ledger.period.post_late_document" => {
            let r = post_late_document(repo, parse(payload)?, now_ms).await?;
            Ok(Some(jcs(&r)?))
        }
        "ledger.period.link_amended_snapshot" => {
            let r = link_amended_snapshot(repo, parse(payload)?, now_ms).await?;
            Ok(Some(jcs(&r)?))
        }
        "ledger.vat.record_buyer_consent" => {
            let r = record_buyer_consent(repo, parse(payload)?, now_ms).await?;
            Ok(Some(jcs(&r)?))
        }
        "ledger.vat.post_ukd_adjustment" => {
            let r = post_ukd_adjustment(repo, parse(payload)?, now_ms).await?;
            Ok(Some(jcs(&r)?))
        }
        "ledger.vat.post_isf_correction" => {
            let r = post_isf_correction(repo, parse(payload)?, now_ms).await?;
            Ok(Some(jcs(&r)?))
        }
        "ledger.stock.record_lot_lineage" => {
            let r = record_lot_lineage(repo, parse(payload)?, now_ms).await?;
            Ok(Some(jcs(&r)?))
        }
        "ledger.period.post_cost_adjustment" => {
            let r = post_cost_adjustment(repo, parse(payload)?, now_ms).await?;
            Ok(Some(jcs(&r)?))
        }
        LATE_DOC_POST_BY_DECISION_CMD => Err(ProblemDetails::from_code(
            "aifina.ledger.decision_dispatch_required",
            "decision-bound late posting requires dispatch_late_posting_by_decision",
        )
        .with_status(400)),
        _ => Ok(None),
    }
}

/// Dispatch a decision-bound `v2` late-document posting command in the active TX, returning JCS.
pub async fn dispatch_late_posting_by_decision<R: LateDocumentDecisionRepository>(
    repo: &mut R,
    ctx: &TenantCtx,
    permissions: LateDateDecisionPermissions,
    current_policy_version: &str,
    payload: &str,
    now_ms: i64,
) -> Result<(LateDocumentPostingOutcome, String), LateDateDecisionRefusal> {
    let cmd: PostLateDocumentByDecisionCommand =
        serde_json::from_str(payload).map_err(|e| LateDateDecisionRefusal {
            problem: invalid(e),
            handoff: None,
        })?;
    let outcome = post_late_document_with_decision(
        repo,
        ctx,
        permissions,
        current_policy_version,
        cmd,
        now_ms,
    )
    .await?;
    let jcs = outcome
        .receipt()
        .to_jcs()
        .map_err(|problem| LateDateDecisionRefusal {
            problem,
            handoff: None,
        })?;
    Ok((outcome, jcs))
}
