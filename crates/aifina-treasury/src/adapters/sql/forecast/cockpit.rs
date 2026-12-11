//! Assemble the two comparison dates inside the authenticated treasury read transaction.
use super::super::helpers::{field, invalid, query_text_rows, scope};
use super::{ForecastTaxRules, authorized, inputs, number};
use crate::forecast::{
    CashGapForecastEngine, CashGapForecastQuery, ForecastInputs, OwnerLiquidity, owner_liquidity,
    owner_liquidity::liquidity,
};
use crate::payment_calendar::AccountRestriction::Earmarked;
use aifina_core::{BusinessDate, CurrencyCode, Money, OrgId, ProblemDetails, TenantCtx, WireMoney};
use aifina_ports::DualDbSqlTx;
use serde_json::Value;

/// View key for the owner cockpit projection.
pub const VIEW: &str = "studio.owner_cockpit";

/// Comparison measures for the prior-week snapshot.
pub struct CockpitMeasures {
    /// Free cash at the comparison date.
    pub free_cash: WireMoney,
    /// Upcoming tax reserve.
    pub tax_reserve: WireMoney,
    /// Month-to-date profit.
    pub profit_mtd: WireMoney,
    /// Forecast minimum cash balance.
    pub forecast_minimum: WireMoney,
    /// Overdue receivables.
    pub overdue_receivables: WireMoney,
}

/// Complete neutral treasury data for the owner cockpit schema compiler.
pub struct CockpitData {
    /// Organization identifier.
    pub org_id: OrgId,
    /// Valuation date.
    pub as_of_day: BusinessDate,
    /// Reporting currency.
    pub currency: CurrencyCode,
    /// Current month-to-date profit.
    pub profit_mtd: WireMoney,
    /// Current overdue receivables.
    pub overdue_receivables: WireMoney,
    /// Prior-week comparison measures.
    pub comparison: CockpitMeasures,
    /// Whether abnormal GL balances exist.
    pub accounting_red: bool,
    /// Computed owner liquidity outlook.
    pub liquidity: OwnerLiquidity,
    /// Earmarked / restricted cash in minor units.
    pub restricted_minor: i64,
    /// Whether the caller requested confirmation mode.
    pub confirmation: bool,
}

async fn observations(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
    month_to_date_profit_sql: &str,
) -> Result<(ForecastInputs, WireMoney, WireMoney), ProblemDetails> {
    let inputs = inputs::load(db, ctx, q, bank_ledger_account, rules).await?;
    let overdue = inputs
        .receivables
        .iter()
        .filter(|r| r.due_day < q.as_of_day)
        .try_fold(0i64, |sum, r| sum.checked_add(r.open.minor))
        .ok_or_else(|| invalid("overdue overflow"))?;
    let start = BusinessDate::new(q.as_of_day.inner().year(), q.as_of_day.inner().month(), 1)
        .map_err(invalid)?;
    let rows = query_text_rows(
        db,
        month_to_date_profit_sql,
        vec![
            ctx.org_id.as_str().into(),
            q.currency.as_str().into(),
            start.to_string().into(),
            q.as_of_day.to_string().into(),
            "99%".into(),
        ],
    )
    .await?;
    let profit = number(
        rows.first().ok_or_else(|| invalid("missing aggregate"))?,
        "profit",
    )?;
    Ok((
        inputs,
        WireMoney::new(profit, q.currency),
        WireMoney::new(overdue, q.currency),
    ))
}

/// Load and compute all treasury and accounting cockpit figures inside the read transaction.
pub async fn load(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    raw: &str,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
    month_to_date_profit_sql: &str,
    has_abnormal_balance_sql: &str,
) -> Result<CockpitData, ProblemDetails> {
    authorized(ctx)?;
    scope(db, ctx).await?;
    let args: Value = serde_json::from_str(raw).map_err(invalid)?;
    let day: BusinessDate = serde_json::from_value(args["asOfDay"].clone()).map_err(invalid)?;
    let rows = query_text_rows(
        db,
        "SELECT functional_currency FROM core_organization WHERE id=$1",
        vec![ctx.org_id.as_str().into()],
    )
    .await?;
    let currency = CurrencyCode::parse(field(
        rows.first()
            .ok_or_else(|| invalid("missing organization"))?,
        "functional_currency",
    )?)
    .map_err(invalid)?;
    let q = CashGapForecastQuery {
        currency,
        as_of_day: day,
        horizon_days: 30,
    };
    let prior = CashGapForecastQuery {
        as_of_day: day.checked_add_days(-7).map_err(invalid)?,
        ..q.clone()
    };
    let (previous, profit_mtd, overdue_receivables) = observations(
        db,
        ctx,
        &prior,
        bank_ledger_account,
        rules,
        month_to_date_profit_sql,
    )
    .await?;
    let forecast = CashGapForecastEngine::project(&ctx.org_id, &prior, &previous)?;
    let comparison = CockpitMeasures {
        free_cash: liquidity(prior.as_of_day, &forecast)?.0,
        tax_reserve: forecast.ens_upcoming_reserve,
        profit_mtd,
        forecast_minimum: forecast.min_balance.p50,
        overdue_receivables,
    };
    let (inputs, profit_mtd, overdue_receivables) = observations(
        db,
        ctx,
        &q,
        bank_ledger_account,
        rules,
        month_to_date_profit_sql,
    )
    .await?;
    let exceptions = db
        .query_rows(
            has_abnormal_balance_sql,
            vec![
                ctx.org_id.as_str().into(),
                currency.as_str().into(),
                day.to_string().into(),
            ],
        )
        .await?;
    let liquidity = owner_liquidity(&ctx.org_id, &q, &inputs)?;
    let restricted = inputs
        .accounts
        .iter()
        .filter(|a| {
            matches!(a.restriction, Earmarked(_))
                || a.ledger_code.split('.').take(2).eq(["55", "ИГК"])
        })
        .try_fold(Money::zero(currency), |sum, a| sum.checked_add(a.balance))
        .map_err(invalid)?;
    Ok(CockpitData {
        org_id: ctx.org_id.clone(),
        as_of_day: day,
        currency,
        profit_mtd,
        overdue_receivables,
        comparison,
        accounting_red: !exceptions.is_empty(),
        liquidity,
        restricted_minor: restricted.minor,
        confirmation: args["confirmation"] == true,
    })
}
