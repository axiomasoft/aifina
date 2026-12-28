//! Server entry point for the shared FinBridge storage operations.
mod apply;
#[cfg(test)]
mod settlement_scenario;
pub use apply::verify_tx_owner;
pub(crate) use apply::write;
pub(crate) mod migration;
use crate::TenantTx;
use aifina_bridges::finbridge::AccountingScope;
use aifina_core::{ProblemDetails, TenantCtx};
pub use migration::install as install_storage;
pub use aifina_store_sqlite::adapters::finbridge::{
    BalanceKind, Delivery, FinBridgeStore, LEGACY_TWO_OF_THREE_LABEL, LateAckRecord, OwnerLease,
    OwnerState, Quarantine, QuarantineIdentity, Schedule, StoredAdjustment, StoredDonorExposure,
    StoredExposureBasis, StoredExposureDiff, StoredReconciliationReceipt, StreamBinding,
    StreamProgress, THREE_WAY_SCHEMA_VERSION, ThreeWayReceiptRecord,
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
    admit_storage(tx).await?;
    FinBridgeStore::bind(super::tax::transaction::Transaction(tx.conn()), ctx).await
}

// The installer refreshes CDC triggers on tables already used by the tenant
// prologue. Waiting for its DDL here can deadlock with that trigger refresh.
async fn admit_storage(tx: &mut TenantTx<'_>) -> Result<(), ProblemDetails> {
    let ready: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock_shared(hashtext('finbridge_storage_install'))",
    )
    .fetch_one(tx.conn())
    .await
    .map_err(aifina_tax::adapters::storage::failure)?;
    if !ready {
        return Err(
            ProblemDetails::from_code("INFRA_RETRYABLE", "Storage upgrade in progress")
                .with_status(503)
                .with_retryable(true),
        );
    }
    Ok(())
}

pub(crate) fn authorize(ctx: &TenantCtx, key: &str) -> Result<(), ProblemDetails> {
    use aifina_store_sqlite::adapters::finbridge::service;
    if (key == service::LOOKUP || service::mutation(key))
        && crate::cqrs_adapters::current_pg_sandbox_mode()
    {
        return Err(aifina_docs::adapters::hitl::denied());
    }
    service::authorize(ctx, key)
}

fn verify_principal(tx: &TenantTx<'_>, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    let bound = &tx.prologue().ctx;
    if bound.tenant_id != ctx.tenant_id.as_str()
        || bound.org_id != ctx.org_id.as_str()
        || bound.actor_id != ctx.actor_id.as_str()
        || bound.visible_direction_ids != ctx.visible_direction_ids
        || bound.read_sensitive != ctx.read_sensitive
        || bound.sandbox
        || bound.active_persona != crate::canonicalize_active_persona(&ctx.active_role_id)
    {
        return Err(aifina_docs::adapters::hitl::denied());
    }
    Ok(())
}

pub(crate) async fn query(
    router: &crate::PlacementRouter,
    ctx: &TenantCtx,
    q: aifina_ports::QueryRequest,
    wait: u32,
) -> Result<aifina_ports::QueryPage, ProblemDetails> {
    authorize(ctx, &q.view_key)?;
    let owner = ctx.clone();
    router
        .execute_consistent_read(
            ctx,
            &ctx.visible_direction_ids,
            ctx.read_sensitive,
            None,
            wait,
            move |tx| {
                Box::pin(async move {
                    verify_principal(tx, &owner).map_err(crate::PgStoreError::Metadata)?;
                    storage(tx, &owner)
                        .await
                        .map_err(crate::PgStoreError::Metadata)?
                        .read_effects(&owner, q.filters)
                        .await
                        .map_err(crate::PgStoreError::Metadata)
                })
            },
        )
        .await
        .map(|(page, _)| page)
        .map_err(|e| e.to_problem_details())
}
