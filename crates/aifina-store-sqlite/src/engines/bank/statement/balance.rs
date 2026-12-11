//! Thin RU bank wrapper delegating to `aifina_treasury::adapters::sql::statement_balance`.
use super::*;
use aifina_core::{BusinessDate, CurrencyCode, WireMoney};
use aifina_treasury::adapters::sql::statement_balance::{self, BalanceStore};
use aifina_treasury::dedup::StatementRow;

struct BalanceAdapter<'a, S>(&'a mut S);

impl<S: StatementStore> aifina_ports::DualDbSqlTx for BalanceAdapter<'_, S> {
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
        args: Vec<aifina_ports::SqlParam>,
    ) -> impl Future<Output = Result<Vec<aifina_ports::SqlRow>, ProblemDetails>> + Send {
        self.0.query_rows(sql, args)
    }

    fn execute(
        &mut self,
        sql: &str,
        args: Vec<aifina_ports::SqlParam>,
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

impl<S: StatementStore> BalanceStore for BalanceAdapter<'_, S> {
    fn account_balance(
        &mut self,
        org: &str,
        code: &str,
        currency: CurrencyCode,
        day: BusinessDate,
    ) -> impl Future<Output = Result<i64, ProblemDetails>> + Send {
        self.0.account_balance(org, code, currency, day)
    }
}

pub(super) async fn reconcile(
    db: &mut impl StatementStore,
    scope: &StatementScope,
    day: BusinessDate,
    balances: &[WireMoney; 2],
    rows: &[StatementRow],
) -> Result<(), ProblemDetails> {
    statement_balance::reconcile(
        &mut BalanceAdapter(db),
        &scope.org,
        &scope.account,
        day,
        balances,
        rows,
    )
    .await
}

pub(super) async fn stored(
    db: &mut impl aifina_ports::DualDbSqlTx,
    scope: &StatementScope,
    period: DateRange,
) -> Result<Vec<(BusinessDate, [WireMoney; 2])>, ProblemDetails> {
    statement_balance::stored(db, &scope.org, &scope.account, period).await
}
