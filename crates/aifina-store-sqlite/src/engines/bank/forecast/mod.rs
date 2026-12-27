//! Thin RU bank wrapper delegating to `aifina_treasury::adapters::sql::forecast`.
pub(crate) mod cockpit;

use crate::engines::bank::{ru_ens_piggy_bank as ens, statement::StatementStore};
use aifina_core::{BusinessDate, Money, ProblemDetails, TenantCtx};
pub use aifina_treasury::adapters::sql::forecast::{GENERATE, VIEW, read};
use aifina_treasury::{
    adapters::sql::forecast::ForecastTaxRules,
    forecast::{query::WorkCalendar, tax_piggy_bank::ScheduledOutflow},
};

pub(super) struct RuForecastRules;

impl ForecastTaxRules for RuForecastRules {
    fn jurisdiction(&self) -> &'static str {
        "RU"
    }

    fn is_working(&self, day_kind: &str) -> Result<bool, ProblemDetails> {
        ens::working(day_kind)
    }

    fn outstanding_tax(
        &self,
        obligation: Money,
        reserved_minor: i64,
    ) -> Result<Money, ProblemDetails> {
        ens::outstanding(obligation, reserved_minor)
    }

    fn verify_due(
        &self,
        calendar: &WorkCalendar,
        first: BusinessDate,
        end: BusinessDate,
        row: &ScheduledOutflow,
    ) -> Result<(), ProblemDetails> {
        ens::verify_due(calendar, first, end, row)
    }
}

pub(crate) async fn generate<S: StatementStore>(
    db: &mut S,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    aifina_treasury::adapters::sql::forecast::generate(
        db,
        ctx,
        raw,
        S::BANK_LEDGER_ACCOUNT,
        &RuForecastRules,
    )
    .await
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
