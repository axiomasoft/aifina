//! Commission membership and segregation of duties at count approval.
use aifina_authz::adaptive_sod::{
    AdaptiveSodEngine, SodAuditRecord, SodAuditSink, SodExecutionContext, SodGovernanceMode,
};
use aifina_core::{AccountId, PrefixedUlid, ProblemDetails, TenantCtx};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Open a stocktake snapshot for a position and commission mandate.
pub const OPEN: &str = "inventory.stocktake.open";
/// Count and attest a warehouse position.
pub const RECORD: &str = "inventory.stocktake.record";
/// Return a recorded stocktake count for revision with an explicit reason.
pub const RETURN: &str = "inventory.stocktake.return";
/// Close an approved count.
pub const APPROVE: &str = "inventory.stocktake.approve_writeoff";
/// Full stocktake snapshot for cross-party reconciliation.
pub const GET: &str = "inventory.stocktake.get";
/// Paginated queue of stocktakes within the organization.
pub const LIST: &str = "inventory.stocktake.list";

/// Immutable commission mandate including the valuation pool for a write-off.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Mandate {
    /// Distinct memberships, all of whom must attest the same count.
    pub members: BTreeSet<PrefixedUlid>,
    /// Inventory account for the shortage.
    pub account_id: AccountId,
    /// Pool valuation method.
    pub method: String,
}
/// Evaluate SOD-07 using the authenticated human and the saved recorder's principal.
pub fn approval(
    ctx: &TenantCtx,
    id: &PrefixedUlid,
    recorder: String,
    mode: Option<SodGovernanceMode>,
    now: i64,
) -> Result<Option<SodAuditRecord>, ProblemDetails> {
    #[derive(Default)]
    struct Audit(Option<SodAuditRecord>);
    impl SodAuditSink for Audit {
        fn record_in_tx(&mut self, entry: SodAuditRecord) -> Result<(), ProblemDetails> {
            self.0 = Some(entry);
            Ok(())
        }
    }
    let mut execution = SodExecutionContext::new(
        ctx.org_id.clone(),
        ctx.actor_id.to_string(),
        APPROVE,
        "stocktake",
        id.to_string(),
        now / 1000,
    );
    execution.mode = mode;
    execution.prior_step_principal_id = Some(recorder);
    execution.prior_step_ability = Some(RECORD.into());
    let mut audit = Audit::default();
    AdaptiveSodEngine::default().evaluate_and_record(&execution, None, &mut audit)?;
    Ok(audit.0)
}

/// Evaluate SOD-07 against every distinct principal who attested a count for this stocktake.
pub fn approval_all(
    ctx: &TenantCtx,
    id: &PrefixedUlid,
    recorders: &[String],
    mode: Option<SodGovernanceMode>,
    now: i64,
) -> Result<Option<SodAuditRecord>, ProblemDetails> {
    let mut seen = BTreeSet::new();
    let mut advisory = None;
    for recorder in recorders {
        if !seen.insert(recorder.as_str()) {
            continue;
        }
        if let Some(record) = approval(ctx, id, recorder.clone(), mode, now)?
            && advisory.is_none()
        {
            advisory = Some(record);
        }
    }
    Ok(advisory)
}
