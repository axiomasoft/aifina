//! Unrestricted cash at the opening of the forecast.
use super::query::{CashGapForecastQuery, Quantiles, TraceEntry, signed, unsigned};
use crate::{bdds_guard::invalid, payment_calendar::AccountRestriction};
use aifina_core::{Money, PrefixedUlid, ProblemDetails, WireMoney};
use std::collections::BTreeSet;

/// One account's closing balance, scope membership and active withdrawal restrictions.
pub struct CashPosition {
    /// Account identifier.
    pub account_id: PrefixedUlid,
    /// Ledger account or subaccount.
    pub ledger_code: String,
    /// Membership in the selected financial cash scope.
    pub fin_cash_scope: bool,
    /// Contractual debit restriction.
    pub restriction: AccountRestriction,
    /// Signed book balance.
    pub balance: Money,
    /// Amount unavailable under active Art. 76 orders.
    pub frozen: Money,
}

/// Calculates available opening cash without counting restricted or clearing balances.
pub struct FreeCashB0Calculator;

impl FreeCashB0Calculator {
    /// Return the opening balance and supporting account evidence.
    pub fn calculate(
        query: &CashGapForecastQuery,
        accounts: &[CashPosition],
    ) -> Result<(WireMoney, Vec<TraceEntry>), ProblemDetails> {
        let mut total = 0_i128;
        let mut trace = Vec::new();
        let mut seen = BTreeSet::new();
        for row in accounts {
            if !seen.insert(&row.account_id) {
                return Err(invalid("Duplicate cash account"));
            }
            let balance = signed(row.balance, query.currency)?;
            let freeze = unsigned(row.frozen, query.currency)?;
            let restricted_code =
                ["55.ИГК", "55.03", "52.тр", "55.04", "57.03"]
                    .iter()
                    .any(|code| {
                        row.ledger_code == *code
                            || row
                                .ledger_code
                                .strip_prefix(code)
                                .is_some_and(|tail| tail.starts_with('.'))
                    });
            let (free, reason) = if !row.fin_cash_scope {
                (0, "outside_cash_scope")
            } else if restricted_code || row.restriction.check_debit(query.as_of_day, None).is_err()
            {
                (0, "restricted_account")
            } else {
                (
                    balance - freeze.min(balance.max(0)),
                    if freeze > 0 {
                        "art76_freeze"
                    } else {
                        "operating_cash"
                    },
                )
            };
            total += free;
            trace.push(TraceEntry {
                day: query.as_of_day,
                source_id: Some(row.account_id.clone()),
                reason,
                contribution: Quantiles::from_minor([free; 3], query.currency)?,
            });
        }
        Ok((
            WireMoney::new(i64::try_from(total).map_err(invalid)?, query.currency),
            trace,
        ))
    }
}
