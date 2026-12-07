//! Authorization of period commands at the journal boundary.
use aifina_core::{ActorKind, ProblemDetails, TenantCtx};

/// Admit privileged human personas from the authenticated context.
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
/// Command identifier used by both hosts.
pub const SOFT_POST: &str = "ledger.post_soft_closed";

/// Commands on financial book locks.
pub fn ability(key: &str) -> Option<&'static str> {
    match key {
        "ledger.period.soft_close" => Some("ledger.period.soft_close"),
        "ledger.period.approve_reopen" | "ledger.period.reopen" => Some("ledger.period.hard_seal"),
        _ => None,
    }
}
