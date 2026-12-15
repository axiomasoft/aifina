//! Thin RU bank wrapper delegating to `aifina_treasury::adapters::sql::treasury_shield`.
use crate::engines::bank::statement::StatementStore;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::RawBankStatementEntry;
pub use aifina_treasury::adapters::sql::treasury_shield::{
    ExpenseGrant, Terms, admitted, protected_budget,
};
use serde_json::Value;

pub(super) async fn order<S: StatementStore>(
    db: &mut S,
    ctx: &TenantCtx,
    account: &str,
    payee: &str,
    form: &Value,
    actual: Option<&RawBankStatementEntry>,
) -> Result<(), ProblemDetails> {
    let order_jcs = aifina_core::canonicalize_jcs_string(form).map_err(|e| {
        aifina_core::problem_from_code("aifina.validation.invalid_payload", e.to_string())
            .with_status(422)
    })?;
    aifina_treasury::adapters::sql::treasury_shield::order(
        db,
        ctx,
        S::BANK_LEDGER_ACCOUNT,
        (account, payee),
        &order_jcs,
        actual,
    )
    .await
}

pub(super) async fn reconcile<S: StatementStore>(
    db: &mut S,
    ctx: &TenantCtx,
    account: &str,
    tx: &str,
    e: &RawBankStatementEntry,
) -> Result<(), ProblemDetails> {
    aifina_treasury::adapters::sql::treasury_shield::reconcile(
        db,
        ctx,
        S::BANK_LEDGER_ACCOUNT,
        account,
        tx,
        e,
    )
    .await
}
