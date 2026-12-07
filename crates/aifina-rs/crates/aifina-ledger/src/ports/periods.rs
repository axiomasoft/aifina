//! Typed command for an audited posting into a soft-closed period.
use crate::domain::journal::PostingGroup;
use aifina_core::{ActorKind, ProblemDetails, TenantCtx};

/// Explicit request sent through the ordinary journal command bus.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SoftPost {
    /// Complete balanced set of book emissions.
    pub posting: PostingGroup,
    /// Explanation stored with the posting and entry-specific permission.
    pub reason: String,
}
/// Fields supplied by a caller requesting a transition at a specific epoch.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LockCommand {
    /// Target book.
    pub book_code: crate::domain::coa::BookScope,
    /// Any date within the month addressed.
    pub period_date: aifina_core::BusinessDate,
    /// Optimistic concurrency version.
    pub expected_epoch: i64,
    /// Basis for the audit record.
    pub reason: String,
    /// Second actor authorizes this requester.
    pub requester_id: Option<aifina_core::ActorId>,
    /// Approval consumed at the bound epoch.
    pub approval_id: Option<aifina_core::PrefixedUlid>,
}
impl LockCommand {
    /// Validate allowed combinations against the verified caller.
    pub fn validate(&self, key: &str, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        let role = ctx
            .active_role_id
            .strip_prefix("builtin.")
            .unwrap_or(&ctx.active_role_id);
        let allowed = match key {
            "ledger.period.soft_close" => {
                matches!(role, "owner" | "standalone_owner" | "cfo")
                    && self.requester_id.is_none()
                    && self.approval_id.is_none()
            }
            "ledger.period.approve_reopen" => {
                matches!(role, "owner" | "chief_accountant")
                    && self
                        .requester_id
                        .as_ref()
                        .is_some_and(|id| id != &ctx.actor_id)
                    && self.approval_id.is_none()
            }
            "ledger.period.reopen" => {
                matches!(role, "owner" | "chief_accountant")
                    && self.requester_id.is_none()
                    && self.approval_id.is_some()
            }
            _ => false,
        };
        if !allowed
            || ctx.actor_kind != ActorKind::Human
            || self.reason.trim().is_empty()
            || self.expected_epoch < 1
            || self.book_code == crate::domain::coa::BookScope::Shared
            || ctx.visible_direction_ids != "*"
        {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_period_transition",
                "full book authority, period epoch and reason required",
            )
            .with_status(403));
        }
        Ok(())
    }
}
