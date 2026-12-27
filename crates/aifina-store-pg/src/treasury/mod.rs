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

    fn load_handoff_state<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Option<String>, ProblemDetails>> {
        Box::pin(async move {
            let org_id = ctx.org_id.as_str().to_owned();
            self.0
                .execute_consistent_read(
                    ctx,
                    &ctx.visible_direction_ids,
                    ctx.read_sensitive,
                    None,
                    500,
                    move |tx| {
                        let org_id = org_id.clone();
                        Box::pin(async move {
                            let exists: bool = sqlx::query_scalar(
                                "SELECT to_regclass('public.bnk_draft_handoff_state') IS NOT NULL",
                            )
                            .fetch_one(tx.conn())
                            .await
                            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                            if !exists {
                                return Ok(None);
                            }
                            let row: Option<String> = sqlx::query_scalar(
                                "SELECT state_jcs FROM public.bnk_draft_handoff_state WHERE org_id = $1",
                            )
                            .bind(&org_id)
                            .fetch_optional(tx.conn())
                            .await
                            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                            Ok(row)
                        })
                    },
                )
                .await
                .map(|(row, _)| row)
                .map_err(|e| e.to_problem_details())
        })
    }

    fn save_handoff_state<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        state_jcs: &'a str,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let org_id = ctx.org_id.as_str().to_owned();
            let payload = state_jcs.to_owned();
            self.0
                .execute_fenced_write(
                    ctx,
                    &self.1,
                    &ctx.visible_direction_ids,
                    ctx.read_sensitive,
                    move |tx| {
                        let (org_id, payload) = (org_id.clone(), payload.clone());
                        Box::pin(async move {
                            sqlx::query(
                                "INSERT INTO public.bnk_draft_handoff_state (org_id, state_jcs)
                                 VALUES ($1, $2)
                                 ON CONFLICT (org_id) DO UPDATE SET state_jcs = EXCLUDED.state_jcs",
                            )
                            .bind(&org_id)
                            .bind(&payload)
                            .execute(tx.conn())
                            .await
                            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                            Ok(())
                        })
                    },
                )
                .await
                .map(|((), _)| ())
                .map_err(|e| e.to_problem_details())
        })
    }

    fn find_draft_job<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        order_id: &'a aifina_core::PaymentId,
    ) -> BoxFuture<'a, Result<Option<aifina_treasury::sync_worker::DraftJobRef>, ProblemDetails>>
    {
        Box::pin(async move {
            let org_id = ctx.org_id.as_str().to_owned();
            let id = order_id.as_str().to_owned();
            self.0
                .execute_consistent_read(
                    ctx,
                    &ctx.visible_direction_ids,
                    ctx.read_sensitive,
                    None,
                    500,
                    move |tx| {
                        let (org_id, id) = (org_id.clone(), id.clone());
                        Box::pin(async move {
                            let row: Option<(String, String, String)> = sqlx::query_as(
                                "SELECT id, request_key, state FROM public.bnk_sync_job
                                 WHERE org_id = $1 AND id = $2 AND job_kind = 'DRAFT'",
                            )
                            .bind(&org_id)
                            .bind(&id)
                            .fetch_optional(tx.conn())
                            .await
                            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                            Ok(row.map(|(job_id, request_key, state)| {
                                aifina_treasury::sync_worker::DraftJobRef {
                                    job_id,
                                    request_key,
                                    state,
                                }
                            }))
                        })
                    },
                )
                .await
                .map(|(row, _)| row)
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
    async fn has_table(&mut self, name: &str) -> Result<bool, ProblemDetails> {
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Ok(false);
        }
        sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("public.{name}"))
            .fetch_one(&mut *self.0)
            .await
            .map_err(aifina_tax::adapters::storage::failure)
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
        Ok(aifina_treasury::adapters::sql::statement_rows::load(
            self,
            ctx,
            "AND id=$2",
            vec![ctx.org_id.as_str().into(), id.as_str().into()],
        )
        .await?
        .pop())
    }
    async fn commit_posting_group_tx(
        &mut self,
        ctx: &TenantCtx,
        group: aifina_ledger::domain::journal::PostingGroup,
        key: &str,
        now: i64,
    ) -> Result<aifina_ledger::domain::journal::sealed::SealedGroup, ProblemDetails> {
        crate::adapters::journal::commit_document(self.0, ctx, group, key, now).await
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
