//! Separate budget request/execution limits and BDR/BDDS register reconciliation.
use std::collections::BTreeMap;

use aifina_core::{CurrencyCode, Money, OrgId, PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::bdds_guard::{LimitPolicy, Reservation, invalid};

/// Budget report family.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BudgetKind {
    /// Budget of Income and Expenses (БДР).
    Bdr,
    /// Cash-Flow Budget (БДДС).
    Bdds,
}

/// Separate request and execution limits for a single budget line.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BudgetLimitPool {
    org_id: OrgId,
    kind: BudgetKind,
    period: String,
    line_id: PrefixedUlid,
    policy: LimitPolicy,
    execution_policy: LimitPolicy,
    request_limit: Money,
    request_reserved: Money,
    execution_limit: Money,
    execution_reserved: Money,
    executed: Money,
}

impl BudgetLimitPool {
    /// Create a budget limit pool with independent request and execution limits.
    pub fn new(
        org_id: OrgId,
        kind: BudgetKind,
        period: impl Into<String>,
        line_id: PrefixedUlid,
        request_limit: Money,
        execution_limit: Money,
        policy: LimitPolicy,
    ) -> Result<Self, ProblemDetails> {
        let period = period.into();
        if period.trim().is_empty() {
            return Err(invalid("Budget period must not be empty"));
        }
        if request_limit.minor < 0
            || execution_limit.minor < 0
            || request_limit.currency != execution_limit.currency
        {
            return Err(invalid("Invalid budget limits or currency mismatch"));
        }
        let zero = Money::new(0, request_limit.currency).map_err(invalid)?;
        Ok(Self {
            org_id,
            kind,
            period,
            line_id,
            policy,
            execution_policy: policy,
            request_limit,
            request_reserved: zero,
            execution_limit,
            execution_reserved: zero,
            executed: zero,
        })
    }

    /// Override the execution-stage policy independently from the request-stage policy.
    pub fn set_execution_policy(&mut self, policy: LimitPolicy) {
        self.execution_policy = policy;
    }

    /// Return the configured execution-stage policy.
    pub fn execution_policy(&self) -> LimitPolicy {
        self.execution_policy
    }

    /// Seed persisted opening balances in the pool's currency.
    pub fn with_opening_balances(
        mut self,
        request_reserved: Money,
        execution_reserved: Money,
        executed: Money,
    ) -> Result<Self, ProblemDetails> {
        let cur = self.request_limit.currency;
        if [request_reserved, execution_reserved, executed]
            .iter()
            .any(|m| m.minor < 0 || m.currency != cur)
        {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.budget_currency_mismatch",
                "Opening balances must be nonnegative and match budget currency",
            )
            .with_status(422));
        }
        execution_reserved.checked_add(executed).map_err(invalid)?;
        self.request_reserved = request_reserved;
        self.execution_reserved = execution_reserved;
        self.executed = executed;
        Ok(self)
    }

    /// Compute execution overrun for `amount` without mutating balances.
    pub fn execution_overrun(&self, amount: Money) -> Result<Money, ProblemDetails> {
        self.validate_amount(amount)?;
        let next_reserved = self
            .execution_reserved
            .checked_add(amount)
            .map_err(invalid)?;
        let total = self.executed.checked_add(next_reserved).map_err(invalid)?;
        let overrun = total
            .minor
            .checked_sub(self.execution_limit.minor)
            .ok_or_else(|| invalid("execution overrun overflow"))?
            .max(0);
        Money::new(overrun, self.execution_limit.currency).map_err(invalid)
    }

    /// Return `(request_reserved, request_limit)`.
    pub fn request_balances(&self) -> (Money, Money) {
        (self.request_reserved, self.request_limit)
    }

    /// Return `(execution_reserved, executed, execution_limit)`.
    pub fn execution_balances(&self) -> (Money, Money, Money) {
        (self.execution_reserved, self.executed, self.execution_limit)
    }

    /// Reserve budget against the request limit only.
    pub fn reserve_request(&mut self, amount: Money) -> Result<Reservation, ProblemDetails> {
        self.validate_amount(amount)?;
        let next = self.request_reserved.checked_add(amount).map_err(invalid)?;
        let over = next.minor > self.request_limit.minor;
        if over && self.policy == LimitPolicy::BlockingEscalate {
            return Ok(Reservation::EscalatedCfo);
        }
        self.request_reserved = next;
        Ok(if over {
            Reservation::Signalled
        } else {
            Reservation::WithinLimit
        })
    }

    /// Release a previously reserved request amount (rollback).
    pub fn rollback_request(&mut self, amount: Money) -> Result<(), ProblemDetails> {
        self.validate_amount(amount)?;
        if amount.minor > self.request_reserved.minor {
            return Err(invalid("Request rollback exceeds reserved balance"));
        }
        self.request_reserved = self.request_reserved.checked_sub(amount).map_err(invalid)?;
        Ok(())
    }

    /// Reserve budget against the execution limit independently of the request limit.
    pub fn reserve_execution(&mut self, amount: Money) -> Result<Reservation, ProblemDetails> {
        self.validate_amount(amount)?;
        let next_reserved = self
            .execution_reserved
            .checked_add(amount)
            .map_err(invalid)?;
        let total = self.executed.checked_add(next_reserved).map_err(invalid)?;
        let over = total.minor > self.execution_limit.minor;
        if over && self.execution_policy == LimitPolicy::BlockingEscalate {
            return Ok(Reservation::EscalatedCfo);
        }
        self.execution_reserved = next_reserved;
        Ok(if over {
            Reservation::Signalled
        } else {
            Reservation::WithinLimit
        })
    }

    /// Release a previously reserved execution amount (rollback).
    pub fn rollback_execution(&mut self, amount: Money) -> Result<(), ProblemDetails> {
        self.validate_amount(amount)?;
        if amount.minor > self.execution_reserved.minor {
            return Err(invalid("Execution rollback exceeds reserved balance"));
        }
        self.execution_reserved = self
            .execution_reserved
            .checked_sub(amount)
            .map_err(invalid)?;
        Ok(())
    }

    /// Settle a reserved execution amount into executed total.
    pub fn settle_execution(&mut self, amount: Money) -> Result<(), ProblemDetails> {
        self.validate_amount(amount)?;
        if amount.minor > self.execution_reserved.minor {
            return Err(invalid("Settlement exceeds execution reserved balance"));
        }
        let next_executed = self.executed.checked_add(amount).map_err(invalid)?;
        self.execution_reserved = self
            .execution_reserved
            .checked_sub(amount)
            .map_err(invalid)?;
        self.executed = next_executed;
        Ok(())
    }

    /// Atomically reduce both request and execution reserves by one settled debit
    /// and transfer that amount into `executed`. Leaves all counters untouched on error.
    pub fn settle_both(&mut self, amount: Money) -> Result<(), ProblemDetails> {
        self.validate_amount(amount)?;
        if amount.minor > self.request_reserved.minor {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.budget_reserve_insufficient",
                "Settlement exceeds request reserved balance",
            )
            .with_status(409));
        }
        if amount.minor > self.execution_reserved.minor {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.budget_reserve_insufficient",
                "Settlement exceeds execution reserved balance",
            )
            .with_status(409));
        }
        let next_request = self.request_reserved.checked_sub(amount).map_err(invalid)?;
        let next_execution = self
            .execution_reserved
            .checked_sub(amount)
            .map_err(invalid)?;
        let next_executed = self.executed.checked_add(amount).map_err(invalid)?;
        self.request_reserved = next_request;
        self.execution_reserved = next_execution;
        self.executed = next_executed;
        Ok(())
    }

    fn validate_amount(&self, amount: Money) -> Result<(), ProblemDetails> {
        if amount.minor <= 0 {
            return Err(invalid("Amount must be positive and match budget currency"));
        }
        if amount.currency != self.request_limit.currency {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.budget_currency_mismatch",
                "Amount currency does not match budget currency",
            )
            .with_status(422));
        }
        Ok(())
    }
}

/// Grouping key for BDR/BDDS reconciliation.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct BudgetPeriodKey {
    /// Budget report family (`BDR` or `BDDS`).
    pub kind: BudgetKind,
    /// Accounting period identifier (e.g. `2026-12`).
    pub period: String,
    /// ISO 4217 currency code.
    pub currency: CurrencyCode,
}

/// Single register row contributing to a BDR/BDDS total.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BudgetRegisterEntry {
    /// Budget report family (`BDR` or `BDDS`).
    pub kind: BudgetKind,
    /// Accounting period identifier.
    pub period: String,
    /// Register amount in minor units.
    pub amount: Money,
}

/// Reported total for one `(kind, period, currency)` bucket.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BudgetReportTotal {
    /// Budget report family (`BDR` or `BDDS`).
    pub kind: BudgetKind,
    /// Accounting period identifier.
    pub period: String,
    /// Reported total in minor units.
    pub total: Money,
}

/// Mismatch between reported BDR/BDDS total and summed register entries.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BudgetReconciliationDiff {
    /// Grouping key for the mismatching bucket.
    pub key: BudgetPeriodKey,
    /// Summed report total in minor units.
    pub report_minor: i64,
    /// Summed register total in minor units.
    pub register_minor: i64,
    /// Difference (`report_minor - register_minor`) in minor units.
    pub diff_minor: i64,
}

/// Reconcile BDR/BDDS report totals against raw register entries by kind, period, and currency.
pub fn reconcile_budget_totals(
    reports: &[BudgetReportTotal],
    entries: &[BudgetRegisterEntry],
) -> Result<(), Vec<BudgetReconciliationDiff>> {
    let mut register_sums: BTreeMap<BudgetPeriodKey, i64> = BTreeMap::new();
    let mut report_sums: BTreeMap<BudgetPeriodKey, i64> = BTreeMap::new();

    for entry in entries {
        let key = BudgetPeriodKey {
            kind: entry.kind,
            period: entry.period.clone(),
            currency: entry.amount.currency,
        };
        let slot = register_sums.entry(key).or_insert(0);
        *slot = slot.checked_add(entry.amount.minor).unwrap_or(i64::MAX);
    }

    for report in reports {
        let key = BudgetPeriodKey {
            kind: report.kind,
            period: report.period.clone(),
            currency: report.total.currency,
        };
        let slot = report_sums.entry(key).or_insert(0);
        *slot = slot.checked_add(report.total.minor).unwrap_or(i64::MAX);
    }

    let mut all_keys: BTreeMap<BudgetPeriodKey, ()> = BTreeMap::new();
    for key in register_sums.keys().chain(report_sums.keys()) {
        all_keys.insert(key.clone(), ());
    }

    let mut diffs = Vec::new();
    for key in all_keys.into_keys() {
        let report_minor = report_sums.get(&key).copied().unwrap_or(0);
        let register_minor = register_sums.get(&key).copied().unwrap_or(0);
        if report_minor != register_minor {
            diffs.push(BudgetReconciliationDiff {
                key,
                report_minor,
                register_minor,
                diff_minor: i64::try_from(i128::from(report_minor) - i128::from(register_minor))
                    .unwrap_or(if report_minor >= register_minor {
                        i64::MAX
                    } else {
                        i64::MIN
                    }),
            });
        }
    }

    if diffs.is_empty() { Ok(()) } else { Err(diffs) }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier, Mutex};
    use std::thread;

    use super::*;

    fn rub(minor: i64) -> Money {
        Money::new(minor, CurrencyCode::RUB).expect("valid RUB money")
    }

    fn usd(minor: i64) -> Money {
        Money::new(minor, CurrencyCode::USD).expect("valid USD money")
    }

    fn pool(request_limit: i64, execution_limit: i64) -> BudgetLimitPool {
        BudgetLimitPool::new(
            OrgId::parse("org_01J00000000000000000000001").expect("org"),
            BudgetKind::Bdds,
            "2026-12",
            PrefixedUlid::parse_with_prefix("bgl", "bgl_01J00000000000000000000001").expect("line"),
            rub(request_limit),
            rub(execution_limit),
            LimitPolicy::BlockingEscalate,
        )
        .expect("pool")
    }

    #[test]
    fn request_and_execution_limits_are_independent() {
        let mut p = pool(10_000, 6_000);
        assert_eq!(
            p.reserve_request(rub(9_000)).expect("req"),
            Reservation::WithinLimit
        );
        assert_eq!(p.request_balances(), (rub(9_000), rub(10_000)));
        assert_eq!(p.execution_balances(), (rub(0), rub(0), rub(6_000)));

        assert_eq!(
            p.reserve_execution(rub(6_500)).expect("exec over"),
            Reservation::EscalatedCfo
        );
        assert_eq!(
            p.reserve_execution(rub(5_000)).expect("exec ok"),
            Reservation::WithinLimit
        );
        p.settle_execution(rub(5_000)).expect("settle");
        assert_eq!(p.execution_balances(), (rub(0), rub(5_000), rub(6_000)));
        assert_eq!(p.request_balances(), (rub(9_000), rub(10_000)));
    }

    #[test]
    fn competing_requests_allow_strictly_one() {
        let shared = Arc::new(Mutex::new(pool(10_000, 10_000)));
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let shared = Arc::clone(&shared);
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                barrier.wait();
                let mut guard = shared.lock().expect("lock");
                guard.reserve_request(rub(6_000)).expect("reserve")
            }));
        }
        let outcomes: Vec<Reservation> = handles
            .into_iter()
            .map(|h| h.join().expect("join"))
            .collect();
        let reserved_count = outcomes
            .iter()
            .filter(|o| **o == Reservation::WithinLimit)
            .count();
        let escalated_count = outcomes
            .iter()
            .filter(|o| **o == Reservation::EscalatedCfo)
            .count();
        assert_eq!(reserved_count, 1);
        assert_eq!(escalated_count, 1);
        assert_eq!(
            shared.lock().expect("lock").request_balances().0,
            rub(6_000)
        );
    }

    #[test]
    fn rollback_releases_reserved_limit() {
        let mut p = pool(10_000, 10_000);
        assert_eq!(
            p.reserve_request(rub(7_000)).expect("first"),
            Reservation::WithinLimit
        );
        assert_eq!(
            p.reserve_request(rub(5_000)).expect("second blocked"),
            Reservation::EscalatedCfo
        );
        p.rollback_request(rub(7_000)).expect("rollback");
        assert_eq!(p.request_balances().0, rub(0));
        assert_eq!(
            p.reserve_request(rub(5_000))
                .expect("second after rollback"),
            Reservation::WithinLimit
        );

        assert_eq!(
            p.reserve_execution(rub(8_000)).expect("exec reserve"),
            Reservation::WithinLimit
        );
        p.rollback_execution(rub(8_000)).expect("exec rollback");
        assert_eq!(p.execution_balances().0, rub(0));
    }

    #[test]
    fn reconcile_bdr_and_bdds_by_currency_and_period() {
        let entries = vec![
            BudgetRegisterEntry {
                kind: BudgetKind::Bdr,
                period: "2026-12".into(),
                amount: rub(120_000),
            },
            BudgetRegisterEntry {
                kind: BudgetKind::Bdr,
                period: "2026-12".into(),
                amount: rub(30_000),
            },
            BudgetRegisterEntry {
                kind: BudgetKind::Bdds,
                period: "2026-12".into(),
                amount: usd(45_000),
            },
        ];
        let reports = vec![
            BudgetReportTotal {
                kind: BudgetKind::Bdr,
                period: "2026-12".into(),
                total: rub(150_000),
            },
            BudgetReportTotal {
                kind: BudgetKind::Bdds,
                period: "2026-12".into(),
                total: usd(45_000),
            },
        ];
        assert!(reconcile_budget_totals(&reports, &entries).is_ok());

        let mut mismatch_reports = reports;
        mismatch_reports[0].total = rub(149_500);
        let diffs = reconcile_budget_totals(&mismatch_reports, &entries).expect_err("diff");
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].key.kind, BudgetKind::Bdr);
        assert_eq!(diffs[0].key.currency, CurrencyCode::RUB);
        assert_eq!(diffs[0].report_minor, 149_500);
        assert_eq!(diffs[0].register_minor, 150_000);
        assert_eq!(diffs[0].diff_minor, -500);
    }
}
