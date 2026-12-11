//! Thin RU bank wrapper delegating to `aifina_treasury::adapters::sql::treasury_requests`.
use crate::{payment_orders, statement::StatementStore};
use aifina_core::{PartyId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{DualDbSqlTx, SqlParam, SqlRow, ValidatedPaymentOrder58n};
pub use aifina_treasury::adapters::sql::treasury_requests::{
    APPROVE, AUTHORIZATION, ApprovalContext, BATCH, BINDING, CALENDAR, CANCEL, CREATE, LIMITS,
    MANAGE, PREFLIGHT_DIR, READ, SETTLE, TreasurySqlHost, command_ability, query,
};
use aifina_treasury::dedup::StatementRow;
use serde_json::Value;
use std::path::Path;

pub(crate) fn invalid(detail: impl std::fmt::Display) -> ProblemDetails {
    crate::storage::invalid(detail)
}

struct Host<'a, S>(&'a mut S);

impl<S: StatementStore> DualDbSqlTx for Host<'_, S> {
    fn lock_entity(
        &mut self,
        org_id: &str,
        key: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        self.0.lock_entity(org_id, key)
    }

    fn query_rows(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> impl Future<Output = Result<Vec<SqlRow>, ProblemDetails>> + Send {
        self.0.query_rows(sql, args)
    }

    fn execute(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> impl Future<Output = Result<u64, ProblemDetails>> + Send {
        self.0.execute(sql, args)
    }

    fn verify_org(
        &mut self,
        ctx: &TenantCtx,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        self.0.verify_org(ctx)
    }
}

impl<S: StatementStore> TreasurySqlHost for Host<'_, S> {
    fn bank_ledger_account_sql(&self) -> &'static str {
        S::BANK_LEDGER_ACCOUNT
    }

    fn lock_budget(
        &mut self,
        org: &str,
        id: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        self.0.lock_budget(org, id)
    }

    fn validate_payment_order(
        &self,
        form: &Value,
    ) -> Result<ValidatedPaymentOrder58n, ProblemDetails> {
        payment_orders::validated_form(form)
    }

    fn preflight_payee(
        &self,
        dir: &Path,
        ctx: &TenantCtx,
        payee_id: &PartyId,
        order: &ValidatedPaymentOrder58n,
        now: i64,
    ) -> Result<(), ProblemDetails> {
        crate::payment_preflight::check(dir, ctx, payee_id, order, now)
    }

    async fn create_payment_order(
        &mut self,
        ctx: &TenantCtx,
        body: &str,
    ) -> Result<(), ProblemDetails> {
        payment_orders::create(self.0, ctx, body).await.map(|_| ())
    }

    async fn load_statement_row(
        &mut self,
        ctx: &TenantCtx,
        id: &PrefixedUlid,
    ) -> Result<Option<StatementRow>, ProblemDetails> {
        Ok(crate::statement::rows::load(
            self.0,
            ctx,
            "AND id=$2",
            vec![ctx.org_id.as_str().into(), id.as_str().into()],
        )
        .await?
        .pop())
    }
}

pub(super) async fn command(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    aifina_treasury::adapters::sql::treasury_requests::command(&mut Host(db), ctx, key, raw, now)
        .await
}
