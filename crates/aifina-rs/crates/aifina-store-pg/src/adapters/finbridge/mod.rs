//! Server entry point for the shared FinBridge storage operations.
pub(crate) mod migration;
use crate::TenantTx;
use aifina_bridges::finbridge::AccountingScope;
use aifina_core::{ProblemDetails, TenantCtx};
pub use aifina_store_sqlite::adapters::finbridge::{
    BalanceKind, Delivery, FinBridgeStore, Quarantine, QuarantineIdentity, Schedule, StreamBinding,
    StreamProgress,
};
use aifina_tax::ports::TaxStorePort;

/// Use the existing eight-GUC transaction for every FinBridge read and write.
pub async fn storage<'a>(
    tx: &'a mut TenantTx<'_>,
    ctx: &TenantCtx,
) -> Result<FinBridgeStore<impl TaxStorePort + 'a>, ProblemDetails> {
    let scope = AccountingScope {
        tenant_id: ctx.tenant_id.clone(),
        org_id: ctx.org_id.clone(),
    };
    if scope.org_id.as_str() != tx.org_id()
        || scope.tenant_id.as_str() != tx.prologue().ctx.tenant_id
    {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "FinBridge transaction scope mismatch",
        )
        .with_status(403));
    }
    FinBridgeStore::bind(super::tax::transaction::Transaction(tx.conn()), ctx).await
}
