//! Thin RU bank wrapper rendering `aifina_studio` owner cockpit from `aifina_treasury` data.
use super::RuForecastRules;
use crate::engines::bank::{statement::StatementStore, storage::encode};
use aifina_analytics::planner::owner_ledger::{HAS_ABNORMAL_BALANCE, MONTH_TO_DATE_PROFIT};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_studio::{
    axf_compiler::{AxfCompiler, ShellPersona},
    personas::owner_cockpit_schema::{
        CashOutlook, OwnerAnalytics, OwnerMeasures, owner_cockpit_schema,
    },
};
pub(crate) use aifina_treasury::adapters::sql::forecast::cockpit::VIEW;
use aifina_treasury::adapters::sql::forecast::cockpit::load;

pub(crate) async fn read<S: StatementStore>(
    db: &mut S,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    aifina_tax::adapters::dispatch::authorize(ctx, Some("report.mgmt.read"), true)?;
    let data = load(
        db,
        ctx,
        raw,
        S::BANK_LEDGER_ACCOUNT,
        &RuForecastRules,
        MONTH_TO_DATE_PROFIT,
        HAS_ABNORMAL_BALANCE,
    )
    .await?;
    let compiler = AxfCompiler {
        persona: ShellPersona::Owner,
        eligible: &|_| true,
        in_budget: &|_| true,
        pdp: &|id| {
            id != "confirm_draft"
                || data.confirmation
                    && aifina_tax::adapters::dispatch::authorize(
                        ctx,
                        Some("bank.draft.push_signed"),
                        true,
                    )
                    .is_ok()
        },
    };
    let analytics = OwnerAnalytics {
        org_id: data.org_id,
        as_of_day: data.as_of_day,
        profit_mtd: data.profit_mtd,
        overdue_receivables: data.overdue_receivables,
        comparison: OwnerMeasures {
            free_cash: data.comparison.free_cash,
            tax_reserve: data.comparison.tax_reserve,
            profit_mtd: data.comparison.profit_mtd,
            forecast_minimum: data.comparison.forecast_minimum,
            overdue_receivables: data.comparison.overdue_receivables,
        },
        accounting_red: data.accounting_red,
    };
    let mut cash = CashOutlook {
        as_of_day: data.liquidity.as_of_day,
        currency: data.liquidity.currency,
        free_cash: data.liquidity.free_cash,
        tax_reserve: data.liquidity.tax_reserve,
        tax_reserve_short: data.liquidity.tax_reserve_short,
        forecast_minimum: data.liquidity.forecast_minimum,
        narrative_ru: data.liquidity.narrative_ru,
    };
    cash.narrative_ru.push_str(&format!(
        "\nЦелевые средства госконтрактов — {} {} (в минимальных единицах).",
        data.restricted_minor,
        data.currency.as_str()
    ));
    encode(&owner_cockpit_schema(
        &compiler,
        &ctx.org_id,
        &cash,
        &analytics,
    )?)
}
