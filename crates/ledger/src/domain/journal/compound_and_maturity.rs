//! Paired (`Dr↔Cr` + storno) and Compound M:N IFRS `JournalEntry` support,
//! plus FSBU 4/2023 & IAS 1 maturity buckets with zero asset/liability netting.

use std::collections::BTreeSet;

use aifina_core::{
    BusinessDate, CurrencyCode, MAX_SAFE_MONEY_MINOR, Money, PrefixedUlid, ProblemDetails,
};
use serde::{Deserialize, Serialize};

use super::{JournalLine, JournalPair, invalid};
use crate::domain::coa::{BookScope, LegSide};

/// Structural shape of a journal entry across statutory and IFRS books.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EntryStructureKind {
    /// Paired `Dr↔Cr` correspondence entry (every line's base amount fully allocated to pairs).
    Paired,
    /// Compound M:N IFRS journal entry (total debits == total credits without 1:1 pair split).
    CompoundManyToMany,
}

/// Unified paired or compound M:N journal entry seam.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StructuredJournalEntry {
    /// Target book (`RSBU`, `MGMT`, `MGMT_ELIM`, `IFRS`, `IFRS_ELIMINATION`).
    pub book_code: BookScope,
    /// Effective civil posting date.
    pub occurred_on: BusinessDate,
    /// Paired vs compound M:N entry mode.
    pub structure: EntryStructureKind,
    /// Optional correspondence grouping identifier for paired statutory postings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correspondence_group_id: Option<PrefixedUlid>,
    /// True for negative red-storno reversals.
    #[serde(default)]
    pub is_storno: bool,
    /// Ordered journal legs (minimum 2).
    pub lines: Vec<JournalLine>,
    /// Explicit correspondence pairs (required when `structure == EntryStructureKind::Paired`).
    #[serde(default)]
    pub pairs: Vec<JournalPair>,
}

impl StructuredJournalEntry {
    /// Validates currency consistency, sign rules, double-entry balance (`SUM(Dr) == SUM(Cr)`),
    /// and paired vs compound M:N structural constraints.
    pub fn validate(&self, functional_currency: CurrencyCode) -> Result<(), ProblemDetails> {
        if self.lines.len() < 2 || self.lines.len() > 9000 {
            return Err(invalid("journal entry requires between 2 and 9000 lines"));
        }
        let mut debit_total: i128 = 0;
        let mut credit_total: i128 = 0;
        let mut has_debit = false;
        let mut has_credit = false;

        for line in &self.lines {
            if line.leg.base_amount.currency != functional_currency
                || line.nu_amount.currency != functional_currency
            {
                return Err(invalid("journal line functional currency mismatch"));
            }
            let base = line.leg.base_amount.minor;
            if base.unsigned_abs() > MAX_SAFE_MONEY_MINOR.unsigned_abs() {
                return Err(invalid("journal line exceeds safe money bound"));
            }
            if (self.is_storno && base > 0) || (!self.is_storno && base < 0) {
                return Err(invalid("journal line sign disagrees with is_storno"));
            }
            match line.leg.side {
                LegSide::Debit => {
                    has_debit = true;
                    debit_total = debit_total
                        .checked_add(i128::from(base))
                        .ok_or_else(|| invalid("debit sum overflow"))?;
                }
                LegSide::Credit => {
                    has_credit = true;
                    credit_total = credit_total
                        .checked_add(i128::from(base))
                        .ok_or_else(|| invalid("credit sum overflow"))?;
                }
            }
        }
        if !has_debit || !has_credit || debit_total != credit_total {
            return Err(invalid("journal entry is out of balance (Dr != Cr)"));
        }

        match self.structure {
            EntryStructureKind::Paired => {
                if self.pairs.is_empty() {
                    return Err(invalid("paired entry requires correspondence pairs"));
                }
                let mut sums = vec![0_i128; self.lines.len()];
                let mut seen = BTreeSet::new();
                for pair in &self.pairs {
                    let dr = usize::from(pair.debit_line_no).checked_sub(1);
                    let cr = usize::from(pair.credit_line_no).checked_sub(1);
                    let (Some(d), Some(c)) = (dr, cr) else {
                        return Err(invalid("pair line numbers start at 1"));
                    };
                    if d >= sums.len()
                        || c >= sums.len()
                        || self.lines[d].leg.side != LegSide::Debit
                        || self.lines[c].leg.side != LegSide::Credit
                        || !seen.insert((d, c))
                    {
                        return Err(invalid("invalid or duplicate correspondence pair"));
                    }
                    if pair.base_amount.currency != functional_currency {
                        return Err(invalid("pair currency mismatch"));
                    }
                    sums[d] = sums[d]
                        .checked_add(i128::from(pair.base_amount.minor))
                        .ok_or_else(|| invalid("pair debit overflow"))?;
                    sums[c] = sums[c]
                        .checked_add(i128::from(pair.base_amount.minor))
                        .ok_or_else(|| invalid("pair credit overflow"))?;
                }
                for (line, allocated) in self.lines.iter().zip(sums) {
                    if allocated != i128::from(line.leg.base_amount.minor) {
                        return Err(invalid(
                            "paired entry line base_amount not fully allocated by pairs",
                        ));
                    }
                }
            }
            EntryStructureKind::CompoundManyToMany => {
                if !self.pairs.is_empty() {
                    return Err(invalid(
                        "compound M:N entry must not mix forced 1:1 correspondence pairs",
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Balance maturity bucket supporting FSBU 4/2023 and IAS 1 current/non-current presentation
/// (strictly separating `<= 12` months from `> 12` months without asset/liability netting).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MaturityBucket {
    /// Payable or receivable on demand (`<= 12` months, current).
    OnDemand,
    /// Remaining contractual maturity up to 3 months (`<= 12` months, current).
    UpTo3Months,
    /// Remaining contractual maturity between 3 and 12 months (`<= 12` months, current).
    From3To12Months,
    /// Remaining contractual maturity strictly exceeding 12 months (non-current).
    Over12Months,
}

impl MaturityBucket {
    /// Returns `true` for short-term / current buckets (`<= 12` months).
    #[must_use]
    pub const fn is_current(self) -> bool {
        matches!(
            self,
            Self::OnDemand | Self::UpTo3Months | Self::From3To12Months
        )
    }

    /// Canonical SQL/wire token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OnDemand => "ON_DEMAND",
            Self::UpTo3Months => "UP_TO_3_MONTHS",
            Self::From3To12Months => "FROM_3_TO_12_MONTHS",
            Self::Over12Months => "OVER_12_MONTHS",
        }
    }
}

/// Single bucketed amount inside a [`MaturitySplit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaturityAllocation {
    /// Maturity horizon bucket.
    pub bucket: MaturityBucket,
    /// Gross carrying amount in this bucket (same sign as total; zero netting permitted).
    pub amount: Money,
}

/// Gross balance split across maturity buckets enforcing FSBU 4/2023 zero-netting conservation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaturitySplit {
    /// Gross carrying balance before split.
    pub total: Money,
    /// Non-overlapping maturity bucket allocations summing exactly to `total`.
    pub buckets: Vec<MaturityAllocation>,
}

impl MaturitySplit {
    /// Validates currency equality, unique buckets, same-sign zero-netting rule, and exact sum.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        let mut seen = BTreeSet::new();
        let mut sum: i128 = 0;
        for alloc in &self.buckets {
            if !seen.insert(alloc.bucket) {
                return Err(invalid("duplicate maturity bucket"));
            }
            if alloc.amount.currency != self.total.currency {
                return Err(invalid("maturity bucket currency mismatch"));
            }
            // Zero asset/liability netting: no bucket may carry an opposite sign to `total`
            // (RU FSBU 4/2023; the pack names the statute, the core message stays neutral).
            if (self.total.minor > 0 && alloc.amount.minor < 0)
                || (self.total.minor < 0 && alloc.amount.minor > 0)
                || (self.total.minor == 0 && alloc.amount.minor != 0)
            {
                return Err(invalid(
                    "netting opposite-sign maturity buckets is forbidden",
                ));
            }
            sum = sum
                .checked_add(i128::from(alloc.amount.minor))
                .ok_or_else(|| invalid("maturity split overflow"))?;
        }
        if sum != i128::from(self.total.minor) {
            return Err(invalid("maturity bucket sum does not equal total balance"));
        }
        Ok(())
    }

    /// Returns total short-term / current portion (`<= 12` months).
    pub fn current_total(&self) -> Result<Money, ProblemDetails> {
        self.sum_where(|b| b.is_current())
    }

    /// Returns total long-term / non-current portion (`> 12` months).
    pub fn non_current_total(&self) -> Result<Money, ProblemDetails> {
        self.sum_where(|b| !b.is_current())
    }

    fn sum_where(&self, pred: impl Fn(MaturityBucket) -> bool) -> Result<Money, ProblemDetails> {
        let mut acc = Money::zero(self.total.currency);
        for alloc in &self.buckets {
            if pred(alloc.bucket) {
                acc = acc
                    .checked_add(alloc.amount)
                    .map_err(|_| invalid("maturity sum overflow"))?;
            }
        }
        Ok(acc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::coa::LegInput;
    use crate::domain::dimensions::HotDimensionSlots;
    use aifina_core::QtyMicro;
    use std::collections::BTreeMap;

    fn leg(side: LegSide, minor: i64, ccy: CurrencyCode) -> Result<JournalLine, ProblemDetails> {
        let m = Money::new(minor, ccy).map_err(|_| invalid("money"))?;
        Ok(JournalLine {
            leg: LegInput {
                account_version_id: PrefixedUlid::generate("acv").map_err(|_| invalid("id"))?,
                side,
                amount: m,
                base_amount: m,
                hot_slots: HotDimensionSlots::default(),
                extra_dims: BTreeMap::new(),
            },
            nu_amount: Money::zero(ccy),
            qty_micro: QtyMicro(0),
            dimension_set_id: None,
            pbu18_origin: None,
            tax_diff_code: None,
            tax_calculation_id: None,
        })
    }

    #[test]
    fn validates_compound_ifrs_mn_entry_and_paired_storno() -> Result<(), ProblemDetails> {
        let usd = CurrencyCode::USD;
        let date = BusinessDate::parse("2026-06-30").map_err(|_| invalid("date"))?;

        // Compound 2-debit x 3-credit IFRS_ELIMINATION entry (M:N)
        let compound = StructuredJournalEntry {
            book_code: BookScope::IfrsElimination,
            occurred_on: date,
            structure: EntryStructureKind::CompoundManyToMany,
            correspondence_group_id: None,
            is_storno: false,
            lines: vec![
                leg(LegSide::Debit, 60_000, usd)?,
                leg(LegSide::Debit, 40_000, usd)?,
                leg(LegSide::Credit, 50_000, usd)?,
                leg(LegSide::Credit, 30_000, usd)?,
                leg(LegSide::Credit, 20_000, usd)?,
            ],
            pairs: vec![],
        };
        compound.validate(usd)?;

        // Paired red-storno entry
        let paired_storno = StructuredJournalEntry {
            book_code: BookScope::Rsbu,
            occurred_on: date,
            structure: EntryStructureKind::Paired,
            correspondence_group_id: Some(
                PrefixedUlid::generate("cgr").map_err(|_| invalid("id"))?,
            ),
            is_storno: true,
            lines: vec![
                leg(LegSide::Debit, -10_000, usd)?,
                leg(LegSide::Credit, -10_000, usd)?,
            ],
            pairs: vec![JournalPair {
                debit_line_no: 1,
                credit_line_no: 2,
                base_amount: Money::new(-10_000, usd).map_err(|_| invalid("m"))?,
                nu_amount: Money::zero(usd),
            }],
        };
        paired_storno.validate(usd)?;
        Ok(())
    }

    #[test]
    fn enforces_fsbu4_maturity_buckets_and_zero_netting() -> Result<(), ProblemDetails> {
        let rub = CurrencyCode::RUB;
        let split = MaturitySplit {
            total: Money::new(150_000, rub).map_err(|_| invalid("m"))?,
            buckets: vec![
                MaturityAllocation {
                    bucket: MaturityBucket::UpTo3Months,
                    amount: Money::new(25_000, rub).map_err(|_| invalid("m"))?,
                },
                MaturityAllocation {
                    bucket: MaturityBucket::From3To12Months,
                    amount: Money::new(50_000, rub).map_err(|_| invalid("m"))?,
                },
                MaturityAllocation {
                    bucket: MaturityBucket::Over12Months,
                    amount: Money::new(75_000, rub).map_err(|_| invalid("m"))?,
                },
            ],
        };
        split.validate()?;
        assert_eq!(split.current_total()?.minor, 75_000);
        assert_eq!(split.non_current_total()?.minor, 75_000);

        // Netting opposite signs to match total must be rejected
        let netted = MaturitySplit {
            total: Money::new(50_000, rub).map_err(|_| invalid("m"))?,
            buckets: vec![
                MaturityAllocation {
                    bucket: MaturityBucket::UpTo3Months,
                    amount: Money::new(100_000, rub).map_err(|_| invalid("m"))?,
                },
                MaturityAllocation {
                    bucket: MaturityBucket::Over12Months,
                    amount: Money::new(-50_000, rub).map_err(|_| invalid("m"))?,
                },
            ],
        };
        assert!(netted.validate().is_err());
        Ok(())
    }
}
