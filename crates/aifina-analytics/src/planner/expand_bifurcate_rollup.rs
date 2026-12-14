//! Expand journal movements to settlement leaves, split the leaf balances, then sum each side.
use std::collections::BTreeMap;

use aifina_core::{AccountId, CurrencyCode, Money, OrgId, PartyId, PrefixedUlid};

/// Normal side of the account being reported.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountKind {
    /// Preserve a negative debit saldo on the debit side.
    Active,
    /// Preserve a negative credit saldo on the credit side.
    Passive,
    /// Split each settlement leaf according to the sign of its balance.
    ActivePassive,
}

/// Dimensions at which debit and credit movements may offset.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettlementGrain {
    /// Net all movements for each party.
    Party,
    /// Net each contract separately within its party.
    Contract,
}

/// One scoped movement, signed debit minus credit (including storno).
#[derive(Clone, Debug)]
pub struct SettlementMovement {
    /// Posting organization.
    pub org: OrgId,
    /// Parent account.
    pub account: AccountId,
    /// Settlement counterparty.
    pub party: PartyId,
    /// Settlement contract, required at contract grain.
    pub contract: Option<PrefixedUlid>,
    /// Debit-positive movement in its original currency.
    pub amount: Money,
}

/// Parent totals after bifurcation, in the currency of the result key.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Balance {
    /// Signed debit-side minor units.
    pub dr: i64,
    /// Signed credit-side minor units.
    pub cr: i64,
    /// Abnormal leaf saldo retained even if other leaves offset it at the parent.
    pub warning: Option<&'static str>,
}

const OVERFLOW: &str = "ERR_QUERY_OVERFLOW";

pub(crate) fn split(
    net: i128,
    kind: AccountKind,
) -> Result<(i128, i128, Option<&'static str>), &'static str> {
    match kind {
        AccountKind::Active => Ok((net, 0, (net < 0).then_some("SYS_ACTIVE_RED_SALDO"))),
        AccountKind::ActivePassive if net >= 0 => Ok((net, 0, None)),
        _ => Ok((
            0,
            net.checked_neg().ok_or(OVERFLOW)?,
            (kind == AccountKind::Passive && net > 0).then_some("SYS_PASSIVE_RED_SALDO"),
        )),
    }
}

/// Computes the balances of a single parent account, rejecting movements outside its scope.
/// Each currency has independent leaves and independent checked totals.
pub fn expand_bifurcate_rollup(
    org: &OrgId,
    account: &AccountId,
    settlement_grain: SettlementGrain,
    kind: AccountKind,
    movements: impl IntoIterator<Item = SettlementMovement>,
) -> Result<BTreeMap<CurrencyCode, Balance>, &'static str> {
    let mut leaves = BTreeMap::new();
    for row in movements {
        if row.org != *org || row.account != *account {
            return Err("ERR_SETTLEMENT_SCOPE");
        }
        let contract = match settlement_grain {
            SettlementGrain::Party => None,
            SettlementGrain::Contract => Some(row.contract.ok_or("ERR_SETTLEMENT_GRAIN")?),
        };
        let net = leaves
            .entry((row.amount.currency, row.party, contract))
            .or_insert(0_i128);
        *net = net
            .checked_add(i128::from(row.amount.minor))
            .ok_or(OVERFLOW)?;
    }
    let mut totals = BTreeMap::new();
    for ((currency, _, _), net) in leaves {
        let (dr, cr, warning) = split(net, kind)?;
        let (debit, credit, flag) = totals.entry(currency).or_insert((0_i128, 0_i128, None));
        *debit = debit.checked_add(dr).ok_or(OVERFLOW)?;
        *credit = credit.checked_add(cr).ok_or(OVERFLOW)?;
        *flag = flag.or(warning);
    }
    totals
        .into_iter()
        .map(|(currency, (dr, cr, warning))| {
            Ok((
                currency,
                Balance {
                    dr: i64::try_from(dr).map_err(|_| OVERFLOW)?,
                    cr: i64::try_from(cr).map_err(|_| OVERFLOW)?,
                    warning,
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn analytics_smoke_expand_bifurcate_active_passive() -> Result<(), Box<dyn std::error::Error>> {
        let org = OrgId::from_parts(0, 0, 0);
        let account = AccountId::from_parts(0, 0, 0);
        let row = |contract, minor, currency| -> Result<_, Box<dyn std::error::Error>> {
            Ok(SettlementMovement {
                org: org.clone(),
                account: account.clone(),
                party: PartyId::from_parts(0, 0, 1),
                contract: Some(PrefixedUlid::from_parts("ctr", 0, 0, contract)?),
                amount: Money::new(minor, currency)?,
            })
        };
        let rows = || {
            Ok::<_, Box<dyn std::error::Error>>([
                row(1, 200_000, CurrencyCode::EUR)?,
                row(1, -50_000, CurrencyCode::EUR)?,
                row(2, -100_000, CurrencyCode::EUR)?,
                row(2, 20, CurrencyCode::USD)?,
            ])
        };
        let run = |grain, kind| {
            Ok::<_, Box<dyn std::error::Error>>(expand_bifurcate_rollup(
                &org,
                &account,
                grain,
                kind,
                rows()?,
            )?)
        };
        let split_result = run(SettlementGrain::Contract, AccountKind::ActivePassive)?;
        assert_eq!(
            split_result[&CurrencyCode::EUR],
            Balance {
                dr: 150_000,
                cr: 100_000,
                warning: None
            }
        );
        assert_eq!(split_result[&CurrencyCode::USD].dr, 20);
        assert_eq!(
            run(SettlementGrain::Party, AccountKind::ActivePassive)?[&CurrencyCode::EUR].dr,
            50_000
        );
        assert_eq!(
            run(SettlementGrain::Contract, AccountKind::Active)?[&CurrencyCode::EUR],
            Balance {
                dr: 50_000,
                cr: 0,
                warning: Some("SYS_ACTIVE_RED_SALDO")
            }
        );
        assert_eq!(
            run(SettlementGrain::Contract, AccountKind::Passive)?[&CurrencyCode::EUR],
            Balance {
                dr: 0,
                cr: -50_000,
                warning: Some("SYS_PASSIVE_RED_SALDO")
            }
        );
        // Valid GL movements can exceed i64 in aggregate. Opposite movements at
        // the same leaf must cancel before narrowing the final amount.
        let maximum = row(1, aifina_core::MAX_GL_MINOR, CurrencyCode::EUR)?;
        let many = || std::iter::repeat_n(maximum.clone(), 9_224);
        assert_eq!(
            expand_bifurcate_rollup(
                &org,
                &account,
                SettlementGrain::Contract,
                AccountKind::ActivePassive,
                many()
            ),
            Err(OVERFLOW)
        );
        let offset = row(1, -aifina_core::MAX_GL_MINOR, CurrencyCode::EUR)?;
        let cancelled = many().chain(std::iter::repeat_n(offset, 9_224));
        assert_eq!(
            expand_bifurcate_rollup(
                &org,
                &account,
                SettlementGrain::Contract,
                AccountKind::ActivePassive,
                cancelled
            )?[&CurrencyCode::EUR],
            Balance::default()
        );
        assert_eq!(split(i128::MIN, AccountKind::ActivePassive), Err(OVERFLOW));
        Ok(())
    }
}
