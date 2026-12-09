//! Derive a 94n opening trial balance from operational register positions.
use super::{DonorTopology, source_adapter::invalid};
use crate::OsvBalanceRow;
use aifina_core::{CurrencyCode, Money};
use aifina_xml_xsd::XmlXsdError;
use std::collections::BTreeMap;

/// Operational balance with a known accounting classification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PositionKind {
    /// Goods on hand.
    Inventory,
    /// Unpaid customer balance.
    Receivable,
    /// Outstanding supplier balance.
    Payable,
    /// Cash in bank.
    Bank,
    /// Cash on hand.
    Cash,
}

/// Positive functional-currency balance and its donor analytical key.
pub struct OperationalPosition {
    /// Determines the 94n opening account and normal side.
    pub kind: PositionKind,
    /// Donor party, contract or stock key.
    pub subconto: String,
    /// Nonnegative open amount.
    pub amount: Money,
}

/// Reconstruct opening balances with the residual explicitly attributed to opening equity.
pub struct OperationalFirstSynthesizer;

impl OperationalFirstSynthesizer {
    /// Aggregate operational positions; report the net opening equity on account 84.
    pub fn synthesize(
        topology: DonorTopology,
        positions: &[OperationalPosition],
    ) -> Result<Vec<OsvBalanceRow>, XmlXsdError> {
        if topology != DonorTopology::OperationalOnly {
            return Err(invalid("expected operational-only donor"));
        }
        let mut accounts = BTreeMap::<(String, String), [i64; 2]>::new();
        let mut net = 0_i128;
        for p in positions {
            if p.amount.currency != CurrencyCode::RUB || p.amount.minor < 0 {
                return Err(invalid("expected nonnegative RUB position"));
            }
            let (account, side) = match p.kind {
                PositionKind::Inventory => ("41.01", 0),
                PositionKind::Receivable => ("62.01", 0),
                PositionKind::Payable => ("60.01", 1),
                PositionKind::Bank => ("51", 0),
                PositionKind::Cash => ("50.01", 0),
            };
            let pair = accounts
                .entry((account.into(), p.subconto.clone()))
                .or_default();
            pair[side] = pair[side]
                .checked_add(p.amount.minor)
                .ok_or_else(|| invalid("opening balance overflow"))?;
            let amount = i128::from(p.amount.minor);
            net += if side == 0 { amount } else { -amount };
        }
        if net != 0 {
            let pair = accounts.entry(("84".into(), String::new())).or_default();
            pair[usize::from(net > 0)] =
                i64::try_from(net.abs()).map_err(|_| invalid("opening equity overflow"))?;
        }
        Ok(accounts
            .into_iter()
            .map(|((account, subconto), [debit, credit])| OsvBalanceRow {
                account,
                subconto,
                opening_debit_minor: debit,
                opening_credit_minor: credit,
                closing_debit_minor: debit,
                closing_credit_minor: credit,
                ..Default::default()
            })
            .collect())
    }
}
