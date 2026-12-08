pub(crate) const MIGRATION: &str = include_str!("../../sql/treasury/bank.sql");
use crate::{
    PerOrgTokenBucket, PgStoreError, PlacementRouter, adapters::tax::transaction::Transaction,
};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::BoxFuture;
use aifina_treasury::sync_worker::{BankWorkStore, Progress, Transition};
use std::sync::Arc;
/// Worker store using the placement writer, its scoped TenantTx and commit fence.
pub struct PgBankStore(pub Arc<PlacementRouter>, pub Arc<PerOrgTokenBucket>);
impl BankWorkStore for PgBankStore {
    fn apply<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        step: Transition,
        now: i64,
    ) -> BoxFuture<'a, Result<Progress, ProblemDetails>> {
        Box::pin(async move {
            let owned = ctx.clone();
            self.0
                .execute_fenced_write(
                    ctx,
                    &self.1,
                    &ctx.visible_direction_ids,
                    ctx.read_sensitive,
                    move |tx| {
                        let (ctx, step) = (owned.clone(), step.clone());
                        Box::pin(async move {
                            aifina_pack_ru_bank::storage::transition(
                                &mut Transaction(tx.conn()),
                                &ctx,
                                step,
                                now,
                            )
                            .await
                            .map_err(PgStoreError::Metadata)
                        })
                    },
                )
                .await
                .map(|(r, _)| r)
                .map_err(|e| e.to_problem_details())
        })
    }
}
