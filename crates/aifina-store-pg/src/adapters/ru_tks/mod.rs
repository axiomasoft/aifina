//! TKS migration and post-commit delivery under the active writer fence.
pub(crate) fn migration() -> Result<String, aifina_schema_gen::SchemaGenError> {
    aifina_schema_gen::ru_tks_tables::upgrade_sql(true)
}
use crate::{PgStoreError, placement_router::PlacementRouter, token_bucket::PerOrgTokenBucket};
use aifina_core::{ProblemDetails, TaxId, TenantCtx};
use aifina_store_sqlite::engines::tks::delivery::{Claim, DeliveryStore, Transition, transition};
pub use aifina_store_sqlite::engines::tks::{approval, submission_orchestrator};

/// Worker dependencies used for every reservation and acknowledgement.
pub struct PgDeliveryStore<'a>(pub &'a PlacementRouter, pub &'a PerOrgTokenBucket);

impl DeliveryStore for PgDeliveryStore<'_> {
    async fn transition(
        &self,
        ctx: &TenantCtx,
        id: &TaxId,
        change: Transition,
        now: i64,
    ) -> Result<Claim, ProblemDetails> {
        let ctx_owned = ctx.clone();
        let id = id.clone();
        self.0
            .execute_fenced_write(
                ctx,
                self.1,
                ctx.visible_direction_ids.as_str(),
                ctx.read_sensitive,
                move |tx| {
                    let (ctx, id, change) = (ctx_owned.clone(), id.clone(), change.clone());
                    Box::pin(async move {
                        transition(
                            &mut super::tax::transaction::Transaction(tx.conn()),
                            &ctx,
                            &id,
                            change,
                            now,
                        )
                        .await
                        .map_err(PgStoreError::Metadata)
                    })
                },
            )
            .await
            .map(|(v, _)| v)
            .map_err(|e| e.to_problem_details())
    }
}

pub(crate) mod bfo;
pub mod receipt_history;
pub use receipt_history::apply_ru_tks_receipt_history_migration;
