//! Assemble the two comparison dates inside the authenticated treasury read transaction.
use super::*;
use aifina_analytics::planner::owner_ledger::{HAS_ABNORMAL_BALANCE, MONTH_TO_DATE_PROFIT};
use aifina_core::{BusinessDate, CurrencyCode};
use aifina_studio::{
    axf_compiler::{AxfCompiler, ShellPersona},
    personas::owner_cockpit_schema::{
        CashOutlook, OwnerAnalytics, OwnerMeasures, owner_cockpit_schema,
    },
};
use aifina_treasury::forecast::{
    ForecastInputs, OwnerLiquidity, owner_liquidity, owner_liquidity::liquidity,
};
use aifina_treasury::payment_calendar::AccountRestriction::Earmarked;

pub(crate) const VIEW: &str = "studio.owner_cockpit";

async fn observations(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
) -> Result<(ForecastInputs, WireMoney, WireMoney), ProblemDetails> {
    let inputs = inputs::load(db, ctx, q).await?;
    let overdue = inputs
        .receivables
        .iter()
        .filter(|r| r.due_day < q.as_of_day)
        .try_fold(0i64, |sum, r| sum.checked_add(r.open.minor))
        .ok_or_else(|| invalid("overdue overflow"))?;
    let start = BusinessDate::new(q.as_of_day.inner().year(), q.as_of_day.inner().month(), 1)
        .map_err(invalid)?;
    let rows = db
        .rows(
            MONTH_TO_DATE_PROFIT,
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

pub(crate) async fn read(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    authorized(ctx)?;
    scope(db, ctx).await?;
    aifina_tax::adapters::dispatch::authorize(ctx, Some("report.mgmt.read"), true)?;
    let args: Value = serde_json::from_str(raw).map_err(invalid)?;
    let day: BusinessDate = serde_json::from_value(args["asOfDay"].clone()).map_err(invalid)?;
    let rows = db
        .rows(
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
    let (previous, profit_mtd, overdue_receivables) = observations(db, ctx, &prior).await?;
    let forecast = CashGapForecastEngine::project(&ctx.org_id, &prior, &previous)?;
    let comparison = OwnerMeasures {
        free_cash: liquidity(prior.as_of_day, &forecast)?.0,
        tax_reserve: forecast.ens_upcoming_reserve,
        profit_mtd,
        forecast_minimum: forecast.min_balance.p50,
        overdue_receivables,
    };
    let (inputs, profit_mtd, overdue_receivables) = observations(db, ctx, &q).await?;
    let exceptions = db
        .rows(
            HAS_ABNORMAL_BALANCE,
            vec![
                ctx.org_id.as_str().into(),
                currency.as_str().into(),
                day.to_string().into(),
            ],
        )
        .await?;
    let compiler = AxfCompiler {
        persona: ShellPersona::Owner,
        eligible: &|_| true,
        in_budget: &|_| true,
        pdp: &|id| {
            id != "confirm_draft"
                || args["confirmation"] == true
                    && aifina_tax::adapters::dispatch::authorize(
                        ctx,
                        Some("bank.draft.push_signed"),
                        true,
                    )
                    .is_ok()
        },
    };
    let analytics = OwnerAnalytics {
        org_id: ctx.org_id.clone(),
        as_of_day: day,
        profit_mtd,
        overdue_receivables,
        comparison,
        accounting_red: !exceptions.is_empty(),
    };
    let mut cash = outlook(owner_liquidity(&ctx.org_id, &q, &inputs)?);
    let restricted = inputs
        .accounts
        .iter()
        .filter(|a| {
            matches!(a.restriction, Earmarked(_))
                || a.ledger_code.split('.').take(2).eq(["55", "ИГК"])
        })
        .try_fold(Money::zero(currency), |sum, a| sum.checked_add(a.balance))
        .map_err(invalid)?;
    cash.narrative_ru.push_str(&format!(
        "\nЦелевые средства госконтрактов — {} {} (в минимальных единицах).",
        restricted.minor,
        currency.as_str()
    ));
    encode(&owner_cockpit_schema(
        &compiler,
        &ctx.org_id,
        &cash,
        &analytics,
    )?)
}

/// Studio renders the cockpit from neutral figures; the treasury projection supplies them.
fn outlook(liquidity: OwnerLiquidity) -> CashOutlook {
    let OwnerLiquidity {
        as_of_day,
        currency,
        free_cash,
        tax_reserve,
        tax_reserve_short,
        forecast_minimum,
        narrative_ru,
    } = liquidity;
    CashOutlook {
        as_of_day,
        currency,
        free_cash,
        tax_reserve,
        tax_reserve_short,
        forecast_minimum,
        narrative_ru,
    }
}
