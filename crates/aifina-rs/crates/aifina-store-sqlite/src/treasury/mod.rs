pub(crate) const MIGRATION: &str = include_str!("../../sql/treasury/bank.sql");
use crate::{
    adapters::tax::transaction::Transaction, local_authority_anchor::LocalAuthorityAnchor,
    standalone_db_opener::SqliteLifecycleHost,
};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::BoxFuture;
use aifina_tax::adapters::storage::failure;
use aifina_treasury::sync_worker::{BankWorkStore, Progress, Transition};
use futures_util::FutureExt;
use std::sync::{Arc, RwLock};
/// Local worker store. The external seal must still match the active writer.
pub struct SqliteBankStore(
    pub Arc<SqliteLifecycleHost>,
    pub Arc<RwLock<LocalAuthorityAnchor>>,
);
impl BankWorkStore for SqliteBankStore {
    fn apply<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        step: Transition,
        now: i64,
    ) -> BoxFuture<'a, Result<Progress, ProblemDetails>> {
        Box::pin(async move {
            crate::adapters::ru_tks::SqliteDeliveryStore(&self.0, &self.1)
                .with_writer(|conn| {
                    aifina_pack_ru_bank::storage::transition(&mut Transaction(conn), ctx, step, now)
                        .now_or_never()
                        .ok_or_else(|| failure("asynchronous SQLite work"))?
                })
                .await
        })
    }
}

impl aifina_pack_ru_bank::statement::StatementStore for Transaction<'_> {
    fn account_balance(
        &mut self,
        org: &str,
        code: &str,
        currency: aifina_core::CurrencyCode,
        day: aifina_core::BusinessDate,
    ) -> impl Future<Output = Result<i64, ProblemDetails>> + Send {
        std::future::ready(
            self.0
                .query_row(
                    include_str!("../../sql/fx_revaluation/spot_balance.sql"),
                    rusqlite::params![org, "RSBU", code, currency.as_str(), day.to_string()],
                    |r| r.get(0),
                )
                .map_err(failure),
        )
    }
}
