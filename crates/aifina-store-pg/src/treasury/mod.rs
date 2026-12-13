mod acquiring_repo;
mod forecast_repo;
mod treasury_repo;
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
                            aifina_store_sqlite::engines::bank::storage::transition(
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

impl aifina_store_sqlite::engines::bank::statement::StatementStore for Transaction<'_> {
    const PACK_HEX: &'static str = "encode(i.pack_bytes,'hex')";
    const BANK_LEDGER_ACCOUNT: &'static str = forecast_repo::BANK_LEDGER_ACCOUNT;
    async fn lock_budget(&mut self, org: &str, id: &str) -> Result<(), ProblemDetails> {
        treasury_repo::lock(self, org, id).await
    }
    async fn account_balance(
        &mut self,
        org: &str,
        code: &str,
        currency: aifina_core::CurrencyCode,
        day: aifina_core::BusinessDate,
    ) -> Result<i64, ProblemDetails> {
        sqlx::query_scalar(include_str!("../../sql/fx_revaluation/spot_balance.sql"))
            .bind(org)
            .bind("RSBU")
            .bind(code)
            .bind(currency.as_str())
            .bind(day.to_string())
            .fetch_one(&mut *self.0)
            .await
            .map_err(aifina_tax::adapters::storage::failure)
    }
    async fn create_payment_order_tx(
        &mut self,
        ctx: &TenantCtx,
        body: &str,
    ) -> Result<(), ProblemDetails> {
        aifina_store_sqlite::engines::bank::payment_orders::create(self, ctx, body)
            .await
            .map(|_| ())
    }
    async fn load_statement_row_tx(
        &mut self,
        ctx: &TenantCtx,
        id: &aifina_core::PrefixedUlid,
    ) -> Result<Option<aifina_treasury::dedup::StatementRow>, ProblemDetails> {
        Ok(aifina_store_sqlite::engines::bank::statement::rows::load(
            self,
            ctx,
            "AND id=$2",
            vec![ctx.org_id.as_str().into(), id.as_str().into()],
        )
        .await?
        .pop())
    }
}

#[test]
fn payment_order_smoke_migration_installs_tenant_guard_and_order_constraints() {
    let ddl = MIGRATION
        .split_once("CREATE TABLE IF NOT EXISTS public.bnk_payment_order_58n")
        .expect("payment order")
        .1;
    assert!(ddl.contains("payer_kpp_102 = '0'"));
    assert!(ddl.contains("FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id)"));
    assert!(ddl.contains(
        "CALL axioma.install_paired_force_rls('public', 'bnk_payment_order_58n', 'org_id'"
    ));
}
