//! Unrestricted cash at the opening of the forecast.
use super::query::{CashGapForecastQuery, Quantiles, TraceEntry, signed, unsigned};
use crate::{bdds_guard::invalid, payment_calendar::AccountRestriction};
use aifina_core::{Money, PrefixedUlid, ProblemDetails, WireMoney};
use serde::Serialize;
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

/// Reconciled opening cash components proving each restriction is deducted exactly once.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpeningBreakdown {
    /// Sum of book balances for all accounts inside the financial cash scope.
    pub gross_in_scope: WireMoney,
    /// Total excluded amount across restricted accounts and active debits freezes.
    pub restricted_total: WireMoney,
    /// Sum of book balances for accounts outside the financial cash scope.
    pub outside_scope_total: WireMoney,
    /// Unrestricted cash available at the start of the forecast (`gross_in_scope - restricted_total`).
    pub free_cash_b0: WireMoney,
    /// Account-level evidence trace supporting every figure above.
    #[serde(skip_serializing)]
    pub trace: Vec<TraceEntry>,
}

impl OpeningBreakdown {
    /// Verify that the proposed opening balance did not subtract restricted cash a second time.
    pub fn verify_opening(&self, candidate_opening: WireMoney) -> Result<(), ProblemDetails> {
        let expected = i128::from(self.gross_in_scope.minor)
            .checked_sub(i128::from(self.restricted_total.minor))
            .ok_or_else(|| invalid("Opening breakdown overflow"))?;
        if self.free_cash_b0.currency != candidate_opening.currency {
            return Err(invalid("Opening currency mismatch"));
        }
        if i128::from(self.free_cash_b0.minor) != expected
            || i128::from(candidate_opening.minor) != expected
        {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.double_deduction_detected",
                format!(
                    "Opening balance mismatch: gross={}, restricted={}, expected_opening={}, got={}",
                    self.gross_in_scope.minor,
                    self.restricted_total.minor,
                    expected,
                    candidate_opening.minor
                ),
            )
            .with_status(409));
        }
        Ok(())
    }
}

/// Calculates available opening cash without counting restricted or clearing balances.
pub struct FreeCashB0Calculator;

impl FreeCashB0Calculator {
    /// Return the opening balance and supporting account evidence.
    pub fn calculate(
        query: &CashGapForecastQuery,
        accounts: &[CashPosition],
    ) -> Result<(WireMoney, Vec<TraceEntry>), ProblemDetails> {
        let breakdown = Self::breakdown(query, accounts)?;
        Ok((breakdown.free_cash_b0, breakdown.trace))
    }

    /// Return the reconciled gross, restricted, out-of-scope and available opening components.
    pub fn breakdown(
        query: &CashGapForecastQuery,
        accounts: &[CashPosition],
    ) -> Result<OpeningBreakdown, ProblemDetails> {
        let mut gross_in_scope = 0_i128;
        let mut restricted_total = 0_i128;
        let mut outside_scope_total = 0_i128;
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
                outside_scope_total += balance;
                (0, "outside_cash_scope")
            } else if restricted_code || row.restriction.check_debit(query.as_of_day, None).is_err()
            {
                gross_in_scope += balance;
                restricted_total += balance;
                (0, "restricted_account")
            } else {
                gross_in_scope += balance;
                let deducted = freeze.min(balance.max(0));
                restricted_total += deducted;
                (
                    balance - deducted,
                    if deducted > 0 {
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
        let wire = |n: i128| {
            Ok::<_, ProblemDetails>(WireMoney::new(
                i64::try_from(n).map_err(invalid)?,
                query.currency,
            ))
        };
        let free_cash_b0 = wire(total)?;
        let breakdown = OpeningBreakdown {
            gross_in_scope: wire(gross_in_scope)?,
            restricted_total: wire(restricted_total)?,
            outside_scope_total: wire(outside_scope_total)?,
            free_cash_b0,
            trace,
        };
        breakdown.verify_opening(free_cash_b0)?;
        Ok(breakdown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{BusinessDate, CurrencyCode};

    fn query() -> CashGapForecastQuery {
        CashGapForecastQuery {
            as_of_day: BusinessDate::new(2026, 12, 21).expect("valid date"),
            horizon_days: 30,
            currency: CurrencyCode::RUB,
        }
    }

    fn money(minor: i64) -> Money {
        Money::new(minor, CurrencyCode::RUB).expect("valid money")
    }

    fn id(prefix: &str, n: u64) -> PrefixedUlid {
        PrefixedUlid::from_parts(prefix, 1, 0, n).expect("valid ulid")
    }

    #[test]
    fn e6_opening_deducts_restriction_once_for_both_freeze_and_earmarked_account() {
        let q = query();

        // Case 1: Single operating account 470 000 RUB with 50 000 RUB frozen.
        let single = vec![CashPosition {
            account_id: id("acc", 1),
            ledger_code: "51".into(),
            fin_cash_scope: true,
            restriction: AccountRestriction::Operating,
            balance: money(47_000_000),
            frozen: money(5_000_000),
        }];
        let b1 = FreeCashB0Calculator::breakdown(&q, &single).expect("breakdown");
        assert_eq!(b1.gross_in_scope.minor, 47_000_000);
        assert_eq!(b1.restricted_total.minor, 5_000_000);
        assert_eq!(b1.free_cash_b0.minor, 42_000_000);
        assert_eq!(
            FreeCashB0Calculator::calculate(&q, &single)
                .expect("calculate")
                .0,
            b1.free_cash_b0
        );

        // Case 2: 420 000 operating + 50 000 earmarked account.
        let split = vec![
            CashPosition {
                account_id: id("acc", 1),
                ledger_code: "51".into(),
                fin_cash_scope: true,
                restriction: AccountRestriction::Operating,
                balance: money(42_000_000),
                frozen: money(0),
            },
            CashPosition {
                account_id: id("acc", 2),
                ledger_code: "51.01".into(),
                fin_cash_scope: true,
                restriction: AccountRestriction::Earmarked(id("ctr", 1)),
                balance: money(5_000_000),
                frozen: money(0),
            },
        ];
        let b2 = FreeCashB0Calculator::breakdown(&q, &split).expect("split breakdown");
        assert_eq!(b2.gross_in_scope.minor, 47_000_000);
        assert_eq!(b2.restricted_total.minor, 5_000_000);
        assert_eq!(b2.free_cash_b0.minor, 42_000_000);

        // Double-deduction candidate (370 000 instead of 420 000) is rejected with 409.
        let err = b1
            .verify_opening(WireMoney::new(37_000_000, CurrencyCode::RUB))
            .expect_err("double deduction rejected");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.treasury.double_deduction_detected");
        assert!(err.detail.contains("47000000"));
        assert!(err.detail.contains("5000000"));
        assert!(err.detail.contains("42000000"));
    }

    #[test]
    fn negative_balance_is_not_double_penalized_by_freeze() {
        let q = query();
        let rows = vec![CashPosition {
            account_id: id("acc", 1),
            ledger_code: "51".into(),
            fin_cash_scope: true,
            restriction: AccountRestriction::Operating,
            balance: money(-1_000_000),
            frozen: money(5_000_000),
        }];
        let b = FreeCashB0Calculator::breakdown(&q, &rows).expect("negative breakdown");
        assert_eq!(b.gross_in_scope.minor, -1_000_000);
        assert_eq!(b.restricted_total.minor, 0);
        assert_eq!(b.free_cash_b0.minor, -1_000_000);
    }
}
