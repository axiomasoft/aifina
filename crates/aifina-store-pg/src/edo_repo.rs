//! Fenced worker transactions for the EDO mailbox.
use crate::{
    PerOrgTokenBucket, PgStoreError, PlacementRouter, adapters::tax::transaction::Transaction,
};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::BoxFuture;
use aifina_store_sqlite::engines::edo_commands::{Change, EdoWorkStore, Work, transition};
use std::sync::Arc;
/// Worker store using the placement writer, its scoped TenantTx and commit fence.
pub struct PgEdoStore(pub Arc<PlacementRouter>, pub Arc<PerOrgTokenBucket>);
impl EdoWorkStore for PgEdoStore {
    fn apply<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        key: &'a str,
        change: Change,
    ) -> BoxFuture<'a, Result<Option<Work>, ProblemDetails>> {
        Box::pin(async move {
            let owned = ctx.clone();
            let key = key.to_owned();
            self.0
                .execute_fenced_write(
                    ctx,
                    &self.1,
                    &ctx.visible_direction_ids,
                    ctx.read_sensitive,
                    move |tx| {
                        let (ctx, key, change) = (owned.clone(), key.clone(), change.clone());
                        Box::pin(async move {
                            transition(&mut Transaction(tx.conn()), &ctx, &key, change)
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
