//! Pure reconciliation of fiscal sales, acquiring registers and bank settlement credits.
pub mod commands;
pub mod posting_service;
pub mod reconciliation_engine;
pub mod subset_sum_solver;

use aifina_core::{Money, MoneyError};
use aifina_ports::AcquiringSlip;
use thiserror::Error;

/// Invalid source evidence. Valid but inconclusive evidence produces a hold.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AcquiringError {
    /// Invalid shift identity or amount.
    #[error("duplicate shift identity or nonpositive expected net")]
    InvalidShift,
    /// A slip cannot establish valid settlement economics.
    #[error("invalid slip identity, gross or fee")]
    InvalidSlip,
    /// Mixed currencies, invalid dates or arithmetic overflow.
    #[error(transparent)]
    Money(#[from] MoneyError),
}

/// Validated net amount for a positive sale, in the slip currency.
pub fn slip_net(slip: &AcquiringSlip) -> Result<Money, AcquiringError> {
    if slip.slip_id.trim().is_empty() || slip.gross_amount.minor <= 0 || slip.fee_amount.minor < 0 {
        return Err(AcquiringError::InvalidSlip);
    }
    let gross = Money::new(slip.gross_amount.minor, slip.gross_amount.currency)?;
    let net = gross.checked_sub(slip.fee_amount)?;
    if net.minor < 0 {
        return Err(AcquiringError::InvalidSlip);
    }
    Ok(net)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dedup::{StatementDedupEngine, StatementScope};
    use aifina_core::{BusinessDate, CurrencyCode, OrgId, PrefixedUlid, WireMoney};
    use aifina_ports::{AcquiringSlipRegistry, BankStatementEntryStatus, RawBankStatementEntry};
    use reconciliation_engine::{
        AcquiringReconciliationEngine as Engine, FiscalReceipt, MatchReferences, MatchRule,
        RegistryEvidence, SettlementMatch,
    };
    use std::collections::BTreeMap;
    use subset_sum_solver::{ShiftCandidate, SubsetMatch, SubsetSumShiftSolver};

    #[test]
    fn acquiring_subset_sum_and_pass1_matching() -> Result<(), Box<dyn std::error::Error>> {
        let ccy = CurrencyCode::parse("XTS")?;
        let amount = |minor| Money::new(minor, ccy);
        let id = |n| PrefixedUlid::from_parts("doc", 0, 0, n);
        let date = BusinessDate::parse("2026-03-02")?;
        let scope = StatementScope {
            org: OrgId::from_parts(0, 0, 1),
            account: id(1)?,
        };
        let entry = RawBankStatementEntry {
            external_entry_id: "settlement".into(),
            provider_tx_id_mutable: false,
            rrn: None,
            sbp_trx_id: None,
            settled_rail: None,
            status: BankStatementEntryStatus::PostedSettled,
            booking_date: date,
            amount: amount(95)?,
            is_credit: true,
            counterparty_name: String::new(),
            counterparty_inn: String::new(),
            purpose: String::new(),
            occurrence_seq: 0,
        };
        let tx = id(2)?;
        let rows = StatementDedupEngine::merge(&scope, &[], &[entry], || tx.clone())?;
        let credit = rows.first().ok_or("missing settled row")?;
        let slip = AcquiringSlip {
            slip_id: "0001".into(),
            gross_amount: amount(100)?,
            fee_amount: amount(5)?,
            vat_rate_nano: 0,
            is_sbp: false,
        };
        let registry = AcquiringSlipRegistry {
            settlement_date: date,
            slips: vec![slip.clone()],
        };
        let refs = MatchReferences {
            network_id: Some("0001".into()),
            rrn: Some("0002".into()),
            authorization: Some("0003".into()),
            terminal: Some("0004".into()),
            shift: Some("0005".into()),
        };
        let references = BTreeMap::from([(slip.slip_id.clone(), refs.clone())]);
        let evidence = RegistryEvidence {
            scope: &scope,
            registry: &registry,
            references: &references,
        };
        let mut receipt = FiscalReceipt {
            scope: scope.clone(),
            id: id(3)?,
            date,
            gross: slip.gross_amount,
            references: refs,
        };
        let weak = FiscalReceipt {
            id: id(10)?,
            references: MatchReferences {
                network_id: None,
                rrn: None,
                authorization: None,
                ..receipt.references.clone()
            },
            ..receipt.clone()
        };
        let weak_slip = AcquiringSlip {
            slip_id: "0002".into(),
            ..slip.clone()
        };
        // A weak slip arriving first cannot consume the receipt with the exact reference.
        let two = AcquiringSlipRegistry {
            settlement_date: date,
            slips: vec![weak_slip.clone(), slip.clone()],
        };
        let mut both_refs = references.clone();
        both_refs.insert(weak_slip.slip_id.clone(), weak.references.clone());
        let pair = RegistryEvidence {
            scope: &scope,
            registry: &two,
            references: &both_refs,
        };
        let links = Engine::match_receipts(&pair, &[receipt.clone(), weak.clone()])?;
        assert_eq!(
            links
                .iter()
                .flatten()
                .map(|l| (&l.receipt_id, l.rule))
                .collect::<Vec<_>>(),
            [
                (&weak.id, MatchRule::ShiftAmount),
                (&receipt.id, MatchRule::NetworkId)
            ]
        );
        let duplicate = FiscalReceipt {
            id: id(11)?,
            ..receipt.clone()
        };
        assert_eq!(
            Engine::reconcile(credit, Some(&evidence), &[receipt.clone(), duplicate], &[])?,
            SettlementMatch::DiscrepancyHold
        );
        for rule in [
            MatchRule::NetworkId,
            MatchRule::RetrievalReference,
            MatchRule::TerminalAuthorization,
            MatchRule::ShiftAmount,
        ] {
            let links = Engine::match_receipts(&evidence, std::slice::from_ref(&receipt))?;
            let link = links[0].as_ref().ok_or("missing receipt match")?;
            assert_eq!(link.rule, rule);
            assert_eq!(
                Engine::reconcile(credit, Some(&evidence), std::slice::from_ref(&receipt), &[])?,
                SettlementMatch::Reconciled {
                    settlement_tx_id: tx.clone(),
                    links: vec![link.clone()]
                }
            );
            match rule {
                MatchRule::NetworkId => receipt.references.network_id = None,
                MatchRule::RetrievalReference => receipt.references.rrn = None,
                MatchRule::TerminalAuthorization => receipt.references.authorization = None,
                MatchRule::ShiftAmount => receipt.references.shift = None,
            }
        }
        let estimated = ShiftCandidate::from_gross(
            scope.clone(),
            id(4)?,
            date,
            amount(101)?,
            aifina_core::RationalRate::new(1, 2)?,
        )?;
        assert_eq!(estimated.net, WireMoney::new(50, ccy));
        let shift = |n, minor, day| -> Result<_, Box<dyn std::error::Error>> {
            Ok(ShiftCandidate {
                scope: scope.clone(),
                shift_id: id(n)?,
                closed_on: date.checked_add_days(day)?,
                net: WireMoney::new(minor, ccy),
            })
        };
        let mut shifts = vec![
            shift(5, 35, 0)?,
            shift(4, 60, -4)?,
            shift(6, 95, -5)?,
            shift(7, 95, 1)?,
        ];
        let decision = |shifts: &[ShiftCandidate]| Engine::reconcile(credit, None, &[], shifts);
        assert_eq!(
            decision(&shifts)?,
            SettlementMatch::SubsetSumProvisional(vec![id(4)?, id(5)?])
        );
        assert_eq!(decision(&shifts[1..])?, SettlementMatch::DiscrepancyHold);
        shifts.push(shift(8, 95, -1)?);
        assert_eq!(decision(&shifts)?, SettlementMatch::DiscrepancyHold);
        // Existing contradictory registry never falls through to a provisional posting.
        assert_eq!(
            Engine::reconcile(credit, Some(&evidence), &[receipt], &shifts[..2])?,
            SettlementMatch::DiscrepancyHold
        );
        let mut full = vec![shift(0, 95, 0)?];
        for i in 1..24 {
            full.push(shift(i, 100, 0)?);
        }
        assert_eq!(
            decision(&full)?,
            SettlementMatch::SubsetSumProvisional(vec![id(0)?])
        );
        full.push(shift(24, 100, 0)?);
        assert_eq!(decision(&full)?, SettlementMatch::DiscrepancyHold);
        assert_eq!(
            SubsetSumShiftSolver::solve(
                &scope,
                date,
                WireMoney::new(1, ccy),
                &[shift(1, i64::MAX, 0)?, shift(2, 1, 0)?]
            ),
            Err(AcquiringError::Money(MoneyError::Overflow))
        );
        let wrong_account = StatementScope {
            account: id(9)?,
            ..scope.clone()
        };
        assert_eq!(
            SubsetSumShiftSolver::solve(&wrong_account, date, credit.entry.amount.into(), &shifts)?,
            SubsetMatch::DiscrepancyHold
        );
        Ok(())
    }
}
