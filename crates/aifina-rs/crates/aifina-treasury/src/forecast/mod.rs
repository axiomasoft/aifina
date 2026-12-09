//! Read-only cash gap projection over one organization's point-in-time inputs.
pub mod ar_bayesian_scorer;
pub mod b2c_projector;
pub mod cash_gap_engine;
pub mod free_cash_b0;
pub mod owner_liquidity;
pub mod query;
pub mod tax_piggy_bank;

pub use cash_gap_engine::CashGapForecastEngine;
pub use owner_liquidity::{OwnerLiquidity, owner_liquidity};
pub use query::{CashGapForecast, CashGapForecastQuery, ForecastInputPort, ForecastInputs};

use aifina_core::{ProblemDetails, TenantCtx};

/// Load a consistent input snapshot and project it for the authenticated organization.
pub async fn forecast(
    port: &dyn ForecastInputPort,
    ctx: &TenantCtx,
    query: &CashGapForecastQuery,
) -> Result<CashGapForecast, ProblemDetails> {
    query.end()?;
    let inputs = port.load(ctx, query).await?;
    CashGapForecastEngine::project(&ctx.org_id, query, &inputs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::{
        ar_bayesian_scorer::{ArBayesianCollectionScorer, Receivable},
        b2c_projector::PendingSettlement,
        free_cash_b0::CashPosition,
        query::{CoverAction, CoverOption},
        tax_piggy_bank::{OutflowKind, ScheduledOutflow},
    };
    use crate::{payment_calendar::AccountRestriction, payment_request::PaymentRequestState};
    use aifina_core::{
        BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, RoundingMode,
        canonicalize_jcs_bytes,
    };
    use aifina_ports::QueryRequest;
    use std::error::Error;

    type TestResult = Result<(), Box<dyn Error>>;

    fn cash(n: i64) -> Money {
        Money {
            minor: n,
            currency: CurrencyCode::RUB,
        }
    }

    fn query() -> Result<CashGapForecastQuery, Box<dyn Error>> {
        Ok(CashGapForecastQuery {
            as_of_day: BusinessDate::new(2026, 6, 5)?,
            horizon_days: 30,
            currency: CurrencyCode::RUB,
        })
    }

    fn inputs(query: &CashGapForecastQuery) -> ForecastInputs {
        ForecastInputs {
            org_id: OrgId::from_parts(1, 0, 1),
            as_of_day: query.as_of_day,
            accounts: vec![],
            ens_credit: cash(0),
            outflows: vec![],
            receivables: vec![],
            acquiring: Default::default(),
            calendar: Default::default(),
            cover_options: vec![],
        }
    }

    #[test]
    fn forecast_liquidity_illusion_and_ens_gap_test() -> TestResult {
        let mut query = query()?;
        let mut inputs = inputs(&query);
        let id = |prefix, n| PrefixedUlid::from_parts(prefix, 1, 0, n);
        for (i, code) in [
            "51",
            "55.ИГК",
            "55.03",
            "52.тр",
            "55.04",
            "57.03",
            "50",
            "51.01",
        ]
        .into_iter()
        .enumerate()
        {
            inputs.accounts.push(CashPosition {
                account_id: id("acc", i as u64)?,
                ledger_code: code.into(),
                fin_cash_scope: code != "50",
                restriction: if code == "51.01" {
                    AccountRestriction::Earmarked(id("ctr", 1)?)
                } else {
                    AccountRestriction::Operating
                },
                balance: cash(40_000_000),
                frozen: cash(5_000_000),
            });
        }
        let saturday = query.as_of_day.checked_add_days(1)?;
        let monday = saturday.checked_add_days(2)?;
        inputs.ens_credit = cash(5_000_000);
        inputs.outflows = vec![
            ScheduledOutflow {
                source_id: id("tax", 1)?,
                kind: OutflowKind::EnsTax,
                due_day: saturday,
                outstanding: cash(70_000_000),
            },
            ScheduledOutflow {
                source_id: id("pay", 1)?,
                kind: OutflowKind::Request(PaymentRequestState::Draft),
                due_day: saturday,
                outstanding: cash(90_000_000),
            },
        ];
        for (n, action, capacity, day) in [
            (1, CoverAction::RequestCredit, 60_000_000, monday),
            (2, CoverAction::AccelerateCollection, 8_000_000, saturday),
            (
                3,
                CoverAction::NegotiateDeferral,
                50_000_000,
                monday.checked_add_days(1)?,
            ),
        ] {
            inputs.cover_options.push(CoverOption {
                source_id: id("doc", n)?,
                action,
                available_day: day,
                capacity: cash(capacity),
            });
        }
        for days in [30, 90] {
            query.horizon_days = days;
            let forecast = CashGapForecastEngine::project(&inputs.org_id, &query, &inputs)?;
            assert_eq!(forecast.free_cash_b0, cash(35_000_000).into());
            assert_eq!(forecast.ens_upcoming_reserve, cash(65_000_000).into());
            assert_eq!(forecast.daily_series.len(), usize::from(days));
            assert_eq!(forecast.daily_series[0].balance.p50.minor, 35_000_000);
            assert_eq!(forecast.first_gap_days, [Some(monday); 3]);
            assert_eq!(forecast.daily_series[2].day, monday);
            assert_eq!(
                forecast.daily_series[2].balance.p50,
                cash(-30_000_000).into()
            );
            assert_eq!(forecast.min_balance.p50.minor, -30_000_000);
            for (offset, day) in forecast.daily_series.iter().enumerate() {
                assert_eq!(day.day, saturday.checked_add_days(i32::try_from(offset)?)?);
                assert!(
                    day.balance.p10.minor <= day.balance.p50.minor
                        && day.balance.p50.minor <= day.balance.p90.minor
                );
            }
            assert!(
                forecast.narrative_summary_ru.contains("2026-06-08")
                    && forecast.narrative_summary_ru.contains("30000000")
            );
            assert!(forecast.drilldown_trace.iter().any(|e| e.day == monday
                && e.reason == "ens_reserve"
                && e.source_id == Some(inputs.outflows[0].source_id.clone())
                && e.contribution.p50.minor == -65_000_000));
            let ranked: Vec<_> = forecast
                .gap_cover_plan
                .iter()
                .map(|r| (r.action, r.amount.minor))
                .collect();
            assert_eq!(
                ranked,
                [
                    (CoverAction::AccelerateCollection, 8_000_000),
                    (CoverAction::RequestCredit, 22_000_000)
                ]
            );
            let bytes = forecast.daily_series_jcs()?;
            assert_eq!(bytes, canonicalize_jcs_bytes(&forecast.daily_series)?);
            assert!(
                String::from_utf8(bytes)?
                    .contains(r#""p50":{"currency":"RUB","minor":"-30000000"}"#)
            );
        }
        assert!(
            CashGapForecastEngine::project(&OrgId::from_parts(1, 0, 2), &query, &inputs).is_err()
        );
        inputs.accounts[0].balance.currency = CurrencyCode::EUR;
        assert!(CashGapForecastEngine::project(&inputs.org_id, &query, &inputs).is_err());
        query.horizon_days = 31;
        assert!(QueryRequest::try_from(&query).is_err());
        Ok(())
    }

    #[test]
    fn forecast_dated_commitments_apply_credit_once() -> TestResult {
        use crate::financial_contracts::{
            ContractSide, FinancialContractKind, FinancialContractScheduleService,
        };
        let query = query()?;
        let mut inputs = inputs(&query);
        let id = |prefix, n| PrefixedUlid::from_parts(prefix, 1, 0, n);
        let monday = query.as_of_day.checked_add_days(3)?;
        let tuesday = monday.checked_add_days(1)?;
        let lease = FinancialContractScheduleService {
            kind: FinancialContractKind::LeasingFsbu25,
            side: ContractSide::Borrower,
            start: monday,
            maturity: tuesday,
            opening: cash(36_500),
            rate_nano: 125_000_000,
            day_basis: 365,
            rounding: RoundingMode::HalfUp,
        };
        let installments = lease.schedule(&[(id("sch", 1)?, tuesday, cash(36_500))])?;
        inputs
            .outflows
            .push(ScheduledOutflow::from_installment(&installments[0])?);
        inputs.ens_credit = cash(55);
        for (i, kind, day, minor) in [
            (1, OutflowKind::EnsTax, monday, 50),
            (2, OutflowKind::EnsTax, tuesday, 30),
            (3, OutflowKind::Payroll, monday, 200),
            (
                4,
                OutflowKind::Request(PaymentRequestState::ApprovedInCalendar),
                tuesday,
                400,
            ),
            (
                5,
                OutflowKind::Request(PaymentRequestState::PartiallyPaid),
                tuesday,
                30,
            ),
            (
                6,
                OutflowKind::Request(PaymentRequestState::Paid),
                tuesday,
                800,
            ),
            (
                7,
                OutflowKind::EnsTax,
                query.as_of_day.checked_add_days(31)?,
                900,
            ),
        ] {
            inputs.outflows.push(ScheduledOutflow {
                source_id: id("doc", i)?,
                due_day: day,
                outstanding: cash(minor),
                kind,
            });
        }
        let result = CashGapForecastEngine::project(&inputs.org_id, &query, &inputs)?;
        assert_eq!(result.ens_upcoming_reserve.minor, 25);
        assert_eq!(result.daily_series[2].balance.minor(), [-200; 3]);
        assert_eq!(result.daily_series[3].balance.minor(), [-37_168; 3]);
        inputs.outflows.reverse();
        let reordered = CashGapForecastEngine::project(&inputs.org_id, &query, &inputs)?;
        assert_eq!(
            canonicalize_jcs_bytes(&result)?,
            canonicalize_jcs_bytes(&reordered)?
        );
        Ok(())
    }

    #[test]
    fn forecast_ar_cutoff_and_b2c_settlement_shift_test() -> TestResult {
        let query = query()?;
        let as_of = query.as_of_day;
        let mut inputs = inputs(&query);
        let mut invoice = Receivable {
            source_id: PrefixedUlid::from_parts("doc", 1, 0, 1)?,
            due_day: as_of.checked_add_days(-45)?,
            collection_day: as_of.checked_add_days(1)?,
            open: cash(900_000_000_000_005),
            collected: 7,
            missed: 1,
            recovery_rate_nano: 500_000_000,
            rounding: RoundingMode::HalfUp,
            art76: false,
            red_zsk: false,
        };
        assert_eq!(
            ArBayesianCollectionScorer::score(&query, &invoice)?.minor(),
            [0, 450_000_000_000_003, 450_000_000_000_003]
        );
        invoice.rounding = RoundingMode::HalfEven;
        assert_eq!(
            ArBayesianCollectionScorer::score(&query, &invoice)?
                .p50
                .minor,
            450_000_000_000_002
        );
        for (age, art76, red_zsk) in [(46, false, false), (45, true, false), (1, false, true)] {
            invoice.due_day = as_of.checked_add_days(-age)?;
            invoice.art76 = art76;
            invoice.red_zsk = red_zsk;
            assert_eq!(
                ArBayesianCollectionScorer::score(&query, &invoice)?.minor(),
                [0; 3]
            );
        }
        inputs.receivables.push(invoice);
        for week in 1..=8 {
            let sat = as_of.checked_add_days(1 - 7 * week)?;
            inputs
                .acquiring
                .daily_sales
                .insert(sat, cash(i64::from(week) * 100));
            inputs
                .acquiring
                .daily_sales
                .insert(sat.checked_add_days(1)?, cash(10));
        }
        // Ninth week's takings cannot leak into this week's seasonal quantiles.
        inputs
            .acquiring
            .daily_sales
            .insert(as_of.checked_add_days(-62)?, cash(100_000));
        let saturday = as_of.checked_add_days(1)?;
        let monday = saturday.checked_add_days(2)?;
        inputs.acquiring.clearing.push(PendingSettlement {
            source_id: PrefixedUlid::from_parts("acq", 1, 0, 1)?,
            value_day: saturday,
            net: cash(50),
        });
        let result = CashGapForecastEngine::project(&inputs.org_id, &query, &inputs)?;
        assert_eq!(inputs.calendar.next_settlement_day(saturday)?, monday);
        assert_eq!(result.daily_series[0].balance.minor(), [0; 3]);
        assert_eq!(result.daily_series[1].balance.minor(), [0; 3]);
        assert_eq!(result.daily_series[2].balance.minor(), [160, 460, 860]);
        assert_eq!(result.daily_series[3].balance.minor(), [160, 460, 860]);
        assert_eq!(result.first_gap_days, [None; 3]);
        inputs.calendar.overrides.insert(monday, false);
        let holiday = CashGapForecastEngine::project(&inputs.org_id, &query, &inputs)?;
        assert_eq!(holiday.daily_series[2].balance.minor(), [0; 3]);
        assert_eq!(holiday.daily_series[3].balance.minor(), [160, 460, 860]);
        Ok(())
    }
}
