//! Account-level liquidity projection and consolidation of matched intercompany movements.
use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{BusinessDate, Money, OrgId, PrefixedUlid, ProblemDetails};

use crate::bdds_guard::invalid;

/// Independent daily opening position supplied by the balance projection.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct CalendarCell {
    /// Cash value date.
    pub day: BusinessDate,
    /// Owner of the bank account.
    pub org_id: OrgId,
    /// Internal bank account.
    pub bnk_account_id: PrefixedUlid,
}

/// Spending restrictions attached to the bank account.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AccountRestriction {
    /// Freely available cash.
    Operating,
    /// 55.ИГК cash can only pay expenses for this contract.
    Earmarked(PrefixedUlid),
    /// 55.03 cash cannot be withdrawn before maturity.
    IrrevocableDeposit(BusinessDate),
}

impl AccountRestriction {
    /// Validate a scheduled debit against the restriction on its funding account.
    pub fn check_debit(
        &self,
        day: BusinessDate,
        linked: Option<&PrefixedUlid>,
    ) -> Result<(), ProblemDetails> {
        match self {
            Self::Earmarked(id) if Some(id) != linked => Err(aifina_core::problem_from_code(
                "aifina.treasury.earmarked_igk_violation",
                "Expense must match the earmarked contract",
            )),
            Self::IrrevocableDeposit(maturity) if day < *maturity => {
                Err(invalid("Irrevocable deposit has not matured"))
            }
            _ => Ok(()),
        }
    }
}

/// Signed cash movement. Outflows are negative.
#[derive(Clone, Debug)]
pub struct CalendarMovement {
    /// Unique source movement.
    pub id: PrefixedUlid,
    /// Bank priority in field 21.
    pub statutory_priority_21: u8,
    /// Internal priority within the statutory tier.
    pub priority_bucket: u8,
    /// Amount in the account currency.
    pub cash: Money,
    /// Expense appropriation for earmarked accounts.
    pub earmarked_contract: Option<PrefixedUlid>,
}

/// Opening cash and flows for one day, organization and bank account.
#[derive(Clone, Debug)]
pub struct AccountDay {
    /// Opening cash in account currency.
    pub opening: Money,
    /// Contractual restriction on debits.
    pub restriction: AccountRestriction,
    /// Cash movements proposed for this cell.
    pub movements: Vec<CalendarMovement>,
}

/// Same-organization transfer proposal with equal and opposite signed amounts through 57.01.
#[derive(Debug)]
pub struct TransferPair {
    /// Account providing unrestricted funds.
    pub source: CalendarCell,
    /// Account with the local shortfall.
    pub destination: CalendarCell,
    /// Negative source leg.
    pub debit_cash: Money,
    /// Positive destination leg.
    pub credit_cash: Money,
}

impl TransferPair {
    /// Clearing account between the two bank legs.
    pub const CLEARING_ACCOUNT: &'static str = "57.01";
}

/// Ordered daily movements, actual projected closing balances and prospective remedies.
#[derive(Debug)]
pub struct PaymentCalendar {
    /// Movements including restricted-account checks, ordered within each cell.
    pub cells: BTreeMap<CalendarCell, AccountDay>,
    /// Projected balance before any proposed transfers.
    pub closing: BTreeMap<CalendarCell, Money>,
    /// LOCAL_ACCOUNT_GAP by account, expressed as a positive shortfall.
    pub local_account_gaps: BTreeMap<CalendarCell, Money>,
    /// Proposed pairs, limited to available cash on the same day.
    pub transfers: Vec<TransferPair>,
}

/// Reciprocal loan leg in a consolidated view.
#[derive(Debug)]
pub struct IntercompanyLeg {
    /// Bank cash-flow cell.
    pub cell: CalendarCell,
    /// Counterparty legal entity.
    pub other_org: OrgId,
    /// Shared loan agreement.
    pub contract: PrefixedUlid,
    /// Receivable or payable ledger account.
    pub ledger_account: String,
    /// Signed movement in original currency.
    pub cash: Money,
}

/// Projects independent daily openings and schedules.
pub struct PaymentCalendarMatrixService;

impl PaymentCalendarMatrixService {
    /// Validate and order movements, then suggest funded transfers without double-allocating surplus.
    pub fn project(
        mut cells: BTreeMap<CalendarCell, AccountDay>,
    ) -> Result<PaymentCalendar, ProblemDetails> {
        let mut closing = BTreeMap::new();
        let mut local_account_gaps = BTreeMap::new();
        let mut free = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for (key, cell) in &mut cells {
            cell.movements.sort_by(|a, b| {
                (a.statutory_priority_21, a.priority_bucket, &a.id).cmp(&(
                    b.statutory_priority_21,
                    b.priority_bucket,
                    &b.id,
                ))
            });
            let mut balance =
                Money::new(cell.opening.minor, cell.opening.currency).map_err(invalid)?;
            for m in &cell.movements {
                if !(1..=5).contains(&m.statutory_priority_21)
                    || !seen.insert((key.org_id.clone(), m.id.clone()))
                {
                    return Err(invalid("Invalid priority or duplicate movement"));
                }
                if m.cash.minor < 0 {
                    cell.restriction
                        .check_debit(key.day, m.earmarked_contract.as_ref())?;
                }
                balance = balance.checked_add(m.cash).map_err(invalid)?;
            }
            closing.insert(key.clone(), balance);
            if balance.minor < 0 {
                local_account_gaps.insert(
                    key.clone(),
                    Money::new(-balance.minor, balance.currency).map_err(invalid)?,
                );
            } else if balance.minor > 0 && cell.restriction.check_debit(key.day, None).is_ok() {
                free.insert(key.clone(), balance);
            }
        }
        let mut transfers = Vec::new();
        for (dest, gap) in &local_account_gaps {
            let mut needed = gap.minor;
            for (source, available) in &mut free {
                if source.day != dest.day
                    || source.org_id != dest.org_id
                    || available.currency != gap.currency
                    || available.minor == 0
                {
                    continue;
                }
                let allocated = needed.min(available.minor);
                transfers.push(TransferPair {
                    source: source.clone(),
                    destination: dest.clone(),
                    debit_cash: Money::new(-allocated, gap.currency).map_err(invalid)?,
                    credit_cash: Money::new(allocated, gap.currency).map_err(invalid)?,
                });
                available.minor -= allocated;
                needed -= allocated;
                if needed == 0 {
                    break;
                }
            }
        }
        Ok(PaymentCalendar {
            cells,
            closing,
            local_account_gaps,
            transfers,
        })
    }

    /// Return the group cash flows after cancelling one reciprocal loan leg per match.
    /// The original movements still contribute to each organization's local cash position.
    pub fn eliminate_vgo(legs: &[IntercompanyLeg]) -> Vec<&IntercompanyLeg> {
        let mut pending = BTreeMap::<_, Vec<usize>>::new();
        let mut eliminated = BTreeSet::new();
        for (index, leg) in legs.iter().enumerate() {
            let lender = match leg.ledger_account.as_str() {
                "58.03" => true,
                "66.03" => false,
                _ => continue,
            };
            if leg.cell.org_id == leg.other_org || leg.cash.minor == 0 {
                continue;
            }
            let Some(opposite) = leg.cash.minor.checked_neg() else {
                continue;
            };
            let scope = (&leg.contract, leg.cell.day, leg.cash.currency);
            let mirror = (scope, &leg.other_org, &leg.cell.org_id, !lender, opposite);
            if let Some(other) = pending.get_mut(&mirror).and_then(Vec::pop) {
                eliminated.extend([index, other]);
            } else {
                pending
                    .entry((
                        scope,
                        &leg.cell.org_id,
                        &leg.other_org,
                        lender,
                        leg.cash.minor,
                    ))
                    .or_default()
                    .push(index);
            }
        }
        legs.iter()
            .enumerate()
            .filter_map(|(i, leg)| (!eliminated.contains(&i)).then_some(leg))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::financial_contracts::{
        ContractSide, FinancialContractKind, FinancialContractScheduleService,
    };
    use aifina_core::{CurrencyCode, RoundingMode};

    #[test]
    fn treasury_request_smoke_calendar_and_contracts() -> Result<(), Box<dyn std::error::Error>> {
        let cash = |n| Money::new(n, CurrencyCode::EUR);
        let id = |prefix, n| PrefixedUlid::from_parts(prefix, 1, 0, n);
        let org = OrgId::from_parts(1, 0, 1);
        let other = OrgId::from_parts(1, 0, 2);
        let day = BusinessDate::new(2026, 12, 8)?;
        let dest = CalendarCell {
            day,
            org_id: org.clone(),
            bnk_account_id: id("bnk", 1)?,
        };
        let source = CalendarCell {
            bnk_account_id: id("bnk", 2)?,
            ..dest.clone()
        };
        let foreign = CalendarCell {
            org_id: other.clone(),
            ..source.clone()
        };
        let next = CalendarCell {
            day: day.checked_add_days(1)?,
            ..source.clone()
        };
        let opening = |n| -> Result<AccountDay, aifina_core::MoneyError> {
            Ok(AccountDay {
                opening: cash(n)?,
                restriction: AccountRestriction::Operating,
                movements: vec![],
            })
        };
        let mut terms = FinancialContractScheduleService {
            kind: FinancialContractKind::TermLoan,
            side: ContractSide::Borrower,
            start: day.checked_add_days(-1)?,
            maturity: next.day,
            opening: cash(36500)?,
            rate_nano: 125_000_000,
            day_basis: 365,
            rounding: RoundingMode::HalfEven,
        };
        let due = [(id("sch", 4)?, day, cash(100)?)];
        let mut scheduled = terms.schedule(&due)?;
        assert_eq!(
            (scheduled[0].interest, scheduled[0].movement.cash),
            (cash(12)?, cash(-112)?)
        );
        terms.rounding = RoundingMode::HalfUp;
        assert_eq!(terms.schedule(&due)?[0].interest, cash(13)?);
        let loan = scheduled.remove(0).movement;
        let mut payable = opening(42)?;
        let movement = |n, tier, bucket| -> Result<CalendarMovement, Box<dyn std::error::Error>> {
            Ok(CalendarMovement {
                id: id("sch", n)?,
                statutory_priority_21: tier,
                priority_bucket: bucket,
                cash: cash(-10)?,
                earmarked_contract: None,
            })
        };
        payable.movements = vec![
            movement(3, 2, 1)?,
            loan,
            movement(2, 2, 1)?,
            movement(1, 2, 0)?,
        ];
        let mut cells = BTreeMap::from([
            (dest.clone(), payable),
            (source.clone(), opening(75)?),
            (foreign.clone(), opening(900)?),
            (next, opening(999)?),
        ]);
        let result = PaymentCalendarMatrixService::project(cells.clone())?;
        let ids: Vec<_> = result.cells[&dest]
            .movements
            .iter()
            .map(|m| m.id.clone())
            .collect();
        assert_eq!(
            ids,
            [id("sch", 1)?, id("sch", 2)?, id("sch", 3)?, id("sch", 4)?]
        );
        assert_eq!(result.closing[&dest], cash(-100)?);
        assert_eq!(result.local_account_gaps[&dest], cash(100)?);
        assert_eq!(result.transfers.len(), 1);
        let pair = &result.transfers[0];
        assert_eq!(
            (
                &pair.source,
                &pair.destination,
                pair.debit_cash,
                pair.credit_cash
            ),
            (&source, &dest, cash(-75)?, cash(75)?)
        );
        assert_eq!(TransferPair::CLEARING_ACCOUNT, "57.01");
        let contract = id("ctr", 1)?;
        cells.get_mut(&dest).ok_or("missing account")?.restriction =
            AccountRestriction::Earmarked(contract.clone());
        let err = PaymentCalendarMatrixService::project(cells.clone())
            .err()
            .ok_or("unrelated expense admitted")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.treasury.earmarked_igk_violation")
        );
        for m in &mut cells.get_mut(&dest).ok_or("missing account")?.movements {
            m.earmarked_contract = Some(contract.clone());
        }
        PaymentCalendarMatrixService::project(cells.clone())?;
        cells.get_mut(&dest).ok_or("missing account")?.restriction =
            AccountRestriction::IrrevocableDeposit(day.checked_add_days(1)?);
        assert!(PaymentCalendarMatrixService::project(cells.clone()).is_err());
        cells.get_mut(&dest).ok_or("missing account")?.restriction =
            AccountRestriction::IrrevocableDeposit(day);
        PaymentCalendarMatrixService::project(cells)?;
        let left = IntercompanyLeg {
            cell: dest,
            other_org: other,
            contract: contract.clone(),
            ledger_account: "58.03".into(),
            cash: cash(-100)?,
        };
        let mut right = IntercompanyLeg {
            cell: foreign,
            other_org: org,
            contract,
            ledger_account: "66.03".into(),
            cash: cash(100)?,
        };
        right.cash = cash(99)?;
        let mut pair = [left, right];
        assert_eq!(PaymentCalendarMatrixService::eliminate_vgo(&pair).len(), 2);
        pair[1].cash = cash(100)?;
        assert!(PaymentCalendarMatrixService::eliminate_vgo(&pair).is_empty());
        Ok(())
    }
}
