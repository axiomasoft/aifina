//! Commission membership and segregation of duties at count approval.
use aifina_authz::adaptive_sod::{
    AdaptiveSodEngine, SodAuditRecord, SodAuditSink, SodExecutionContext, SodGovernanceMode,
};
use aifina_core::{AccountId, PrefixedUlid, ProblemDetails, TenantCtx};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Count and attest a warehouse position.
pub const RECORD: &str = "inventory.stocktake.record";
/// Close an approved count.
pub const APPROVE: &str = "inventory.stocktake.approve_writeoff";
/// Quantity-only snapshot.
pub const GET: &str = "inventory.stocktake.get";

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
