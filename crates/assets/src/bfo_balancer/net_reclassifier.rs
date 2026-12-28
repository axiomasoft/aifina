//! Present balances within one pack-selected netting group and split principal by maturity.
use crate::lease::{LeaseKey, LeaseRepository, lifecycle_service::Lease};
use crate::model::AssetError;
use aifina_core::{BusinessDate, Money};

/// Presentation election for a single eligible counterparty/contract group.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BalancePresentation {
    /// Present debit and credit balances on their respective sides.
    Gross,
    /// Offset the balances and classify the signed remainder.
    Net,
}

/// Nonnegative amounts to post to the pack's asset and liability lines.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PresentedBalance {
    /// Reportable debit balance.
    pub asset: Money,
    /// Reportable credit balance.
    pub liability: Money,
}

/// Apply one pack election before aggregating groups into report lines.
pub fn present_balance(
    debit: Money,
    credit: Money,
    rule: BalancePresentation,
) -> Result<PresentedBalance, AssetError> {
    let zero = Money::zero(debit.currency);
    zero.checked_add(debit)?;
    zero.checked_add(credit)?;
    if debit.minor < 0 || credit.minor < 0 {
        return Err(AssetError::Invalid(
            "gross debit and credit must be nonnegative",
        ));
    }
    let offset = match rule {
        BalancePresentation::Gross => zero,
        BalancePresentation::Net => Money::new(debit.minor.min(credit.minor), debit.currency)?,
    };
    Ok(PresentedBalance {
        asset: debit.checked_sub(offset)?,
        liability: credit.checked_sub(offset)?,
    })
}

/// Capital advance carried as a non-current asset after deducting recoverable input tax.
pub fn net_capex_advance(gross: Money, recoverable_tax: Money) -> Result<Money, AssetError> {
    let balance = present_balance(gross, recoverable_tax, BalancePresentation::Net)?;
    if balance.liability.minor != 0 {
        return Err(AssetError::Invalid("recoverable tax exceeds advance"));
    }
    Ok(balance.asset)
}

/// Portions of an outstanding principal balance on the reporting date.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MaturitySplit {
    /// Overdue principal and principal maturing within twelve calendar months.
    pub current: Money,
    /// Principal maturing later.
    pub noncurrent: Money,
}

impl MaturitySplit {
    /// Read the active revision at its current posting boundary using the tenant-scoped key.
    pub fn from_lease(repo: &mut impl LeaseRepository, key: &LeaseKey) -> Result<Self, AssetError> {
        let lease = repo
            .load(key)?
            .ok_or(AssetError::Invalid("lease not found"))?;
        if lease.key() != key {
            return Err(AssetError::Invalid("lease key mismatch"));
        }
        Self::from_revision(&lease)
    }

    /// Split the carrying liability using the active schedule's principal reductions.
    pub fn from_revision(lease: &Lease) -> Result<Self, AssetError> {
        let total = lease.balances().liability;
        let current = lease.current_principal()?;
        Ok(Self {
            current,
            noncurrent: total.checked_sub(current)?,
        })
    }

    /// Classify unpaid contractual principal, including overdue installments.
    /// The complete schedule must reconcile to the carrying principal before rounding.
    pub fn from_loan(
        as_of: BusinessDate,
        outstanding: Money,
        unpaid: &[(BusinessDate, Money)],
    ) -> Result<Self, AssetError> {
        let date = as_of.inner();
        let year = date.year() + 1;
        let last_day = BusinessDate::new(year, date.month(), 1)?
            .inner()
            .days_in_month();
        let horizon = BusinessDate::new(year, date.month(), date.day().min(last_day))?;
        let zero = Money::zero(outstanding.currency);
        let mut split = Self {
            current: zero,
            noncurrent: zero,
        };
        for &(due, principal) in unpaid {
            if principal.minor < 0 {
                return Err(AssetError::Invalid("negative loan principal"));
            }
            let bucket = if due <= horizon {
                &mut split.current
            } else {
                &mut split.noncurrent
            };
            *bucket = bucket.checked_add(principal)?;
        }
        if split.current.checked_add(split.noncurrent)? != outstanding {
            return Err(AssetError::Invalid(
                "loan schedule differs from outstanding principal",
            ));
        }
        Ok(split)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bfo_balancer::{BalanceLine, balance_statement, rub},
        commands::EffectiveChange,
        lease::{
            DiscountMethod, Installment, LeaseMode, LeaseTerms, PaymentTiming,
            commands::{ModifyLease, RecognizeLease},
            lifecycle_service::recognize,
        },
        model::{AssetId, AssetKey},
    };
    use aifina_core::{CurrencyCode, OrgId, PrefixedUlid, RationalRate, RoundingMode};

    #[test]
    fn bfo_net_reclassifier_core() -> Result<(), AssetError> {
        let net = net_capex_advance(rub(120_000_000), rub(20_000_000))?;
        let leaf = [BalanceLine {
            code: "construction-advances",
            amount: net,
            frozen: false,
            plug: false,
        }];
        assert_eq!(
            balance_statement(&leaf, &leaf, RoundingMode::HalfUp)?.total,
            1_000
        );
        assert_eq!(net, rub(100_000_000));
        assert!(net_capex_advance(rub(1), rub(2)).is_err());
        assert!(
            present_balance(
                net,
                Money::zero(CurrencyCode::USD),
                BalancePresentation::Gross
            )
            .is_err()
        );
        for (rule, asset, liability) in [
            (BalancePresentation::Net, 0, 10),
            (BalancePresentation::Gross, 20, 30),
        ] {
            assert_eq!(
                present_balance(rub(20), rub(30), rule)?,
                PresentedBalance {
                    asset: rub(asset),
                    liability: rub(liability)
                }
            );
        }

        // Balloon lease. Net installments include interest, VAT is separate.
        let start = BusinessDate::new(2026, 1, 1)?;
        let mut terms = LeaseTerms {
            start,
            timing: PaymentTiming::Arrears,
            mode: LeaseMode::Discounted,
            discount: DiscountMethod::MonthlyNominal(RationalRate::new(12, 100)?),
            rounding: RoundingMode::HalfUp,
            installments: Vec::new(),
        };
        for month in 1_i8..=13 {
            terms.installments.push(Installment {
                until: BusinessDate::new(2026 + i16::from(month / 12), month % 12 + 1, 1)?,
                net: rub(8_000_000),
                vat: rub(1_600_000),
            });
        }
        let lease = recognize(RecognizeLease {
            key: LeaseKey {
                asset: AssetKey {
                    org_id: OrgId::from_parts(1, 0, 1),
                    asset_id: AssetId::from_parts(1, 0, 2),
                },
                contract_id: PrefixedUlid::from_parts("lse", 1, 0, 3)
                    .map_err(|_| AssetError::Invalid("lease fixture id"))?,
            },
            terms: terms.clone(),
            locked_through: None,
        })?
        .lease;
        terms.installments[11].net = rub(24_951_948);
        terms.installments[12].net = rub(108_368_607);
        let revised = lease
            .modify(ModifyLease {
                change: EffectiveChange {
                    effective_on: start,
                    locked_through: None,
                    prior_units: 0,
                },
                remaining: terms,
            })?
            .lease;
        let split = MaturitySplit::from_revision(&revised)?;
        assert_eq!(
            split,
            MaturitySplit {
                current: rub(93_008_403),
                noncurrent: rub(107_295_652)
            }
        );
        assert_ne!(split, MaturitySplit::from_revision(&lease)?);

        let as_of = BusinessDate::new(2024, 2, 29)?;
        let unpaid = [
            (as_of.checked_add_days(-1)?, rub(3)),
            (BusinessDate::new(2025, 2, 28)?, rub(5)),
            (BusinessDate::new(2025, 3, 1)?, rub(7)),
        ];
        assert_eq!(
            MaturitySplit::from_loan(as_of, rub(15), &unpaid)?,
            MaturitySplit {
                current: rub(8),
                noncurrent: rub(7)
            }
        );
        assert!(MaturitySplit::from_loan(as_of, rub(16), &unpaid).is_err());
        Ok(())
    }
}
