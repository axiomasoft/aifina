//! 4-tier exclusive fiscal receipt allocation and bank settlement credit reconciliation.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{BusinessDate, Money, PrefixedUlid};

use crate::dedup::{NormalizedStatementRow, StatementScope};
use crate::domain::{AcquiringSlipBatch, AcquiringSlipItem};

use super::{
    AcquiringError, slip_item_net,
    subset_sum_solver::{ShiftCandidate, SubsetMatch, SubsetSumShiftSolver},
};

/// Provider evidence shared by operational receipts and acquirer registry rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MatchReferences {
    /// Stable network payment identifier.
    pub network_id: Option<String>,
    /// Retrieval reference number.
    pub rrn: Option<String>,
    /// Authorization code preserving leading zeros.
    pub authorization: Option<String>,
    /// Merchant terminal identifier.
    pub terminal: Option<String>,
    /// Terminal shift identifier.
    pub shift: Option<String>,
}

/// Operational/fiscal receipt evidence for an electronic payment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalReceipt {
    /// Owning organization and receiving bank account.
    pub scope: StatementScope,
    /// Stable source receipt identifier.
    pub id: PrefixedUlid,
    /// Business date of sale.
    pub date: BusinessDate,
    /// Gross electronic tender.
    pub gross: Money,
    /// Network and terminal matching references.
    pub references: MatchReferences,
}

/// Provider slip batch paired with optional extra reference enrichments keyed by `slip_id`.
pub struct RegistryEvidence<'a> {
    /// Scope in which the provider registry was imported.
    pub scope: &'a StatementScope,
    /// Normalized acquiring slip batch.
    pub registry: &'a AcquiringSlipBatch,
    /// Additional references keyed by provider `slip_id`.
    pub references: &'a BTreeMap<String, MatchReferences>,
}

/// Matching evidence tier, ordered strongest to weakest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchRule {
    /// Stable network transaction identifier.
    NetworkId,
    /// Retrieval reference number.
    RetrievalReference,
    /// Authorization code at the same terminal.
    TerminalAuthorization,
    /// Unique amount at the same terminal and shift.
    ShiftAmount,
}

fn non_empty_eq(a: &Option<String>, b: &Option<String>) -> bool {
    a.as_deref().is_some_and(|s| !s.trim().is_empty()) && a == b
}

fn rank(a: &MatchReferences, b: &MatchReferences) -> Option<MatchRule> {
    // A conflicting stronger identifier cannot be repaired by a weaker coincidence.
    for (left, right, rule) in [
        (&a.network_id, &b.network_id, MatchRule::NetworkId),
        (&a.rrn, &b.rrn, MatchRule::RetrievalReference),
    ] {
        if left.as_ref().is_some_and(|s| !s.trim().is_empty())
            && right.as_ref().is_some_and(|s| !s.trim().is_empty())
        {
            return (left == right).then_some(rule);
        }
    }
    if !non_empty_eq(&a.terminal, &b.terminal) {
        return None;
    }
    if a.authorization.is_some() && b.authorization.is_some() {
        return non_empty_eq(&a.authorization, &b.authorization)
            .then_some(MatchRule::TerminalAuthorization);
    }
    non_empty_eq(&a.shift, &b.shift).then_some(MatchRule::ShiftAmount)
}

fn effective_refs(
    slip: &AcquiringSlipItem,
    overrides: &BTreeMap<String, MatchReferences>,
) -> MatchReferences {
    if let Some(extra) = overrides.get(&slip.slip_id) {
        MatchReferences {
            network_id: extra.network_id.clone().or_else(|| slip.network_id.clone()),
            rrn: extra.rrn.clone().or_else(|| slip.rrn.clone()),
            authorization: extra
                .authorization
                .clone()
                .or_else(|| slip.authorization_code.clone()),
            terminal: extra.terminal.clone().or_else(|| slip.terminal_id.clone()),
            shift: extra.shift.clone().or_else(|| slip.shift_ref.clone()),
        }
    } else {
        MatchReferences {
            network_id: slip.network_id.clone(),
            rrn: slip.rrn.clone(),
            authorization: slip.authorization_code.clone(),
            terminal: slip.terminal_id.clone(),
            shift: slip.shift_ref.clone(),
        }
    }
}

/// Exclusive receipt-to-slip allocation link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiptLink {
    /// Provider slip reference.
    pub slip_id: String,
    /// Receipt allocated to the slip.
    pub receipt_id: PrefixedUlid,
    /// Strongest tier that established the link.
    pub rule: MatchRule,
}

/// Reconciliation disposition for a settled bank credit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettlementMatch {
    /// All slips linked exclusively and total net equals the bank settlement credit.
    Reconciled {
        /// Durable statement entry identifier.
        settlement_tx_id: PrefixedUlid,
        /// Unique receipt links in registry order.
        links: Vec<ReceiptLink>,
    },
    /// Missing registry; unique shift combination inferred awaiting confirmation.
    SubsetSumProvisional(Vec<PrefixedUlid>),
    /// Inconclusive or conflicting evidence; zero accounting effect.
    DiscrepancyHold,
}

/// Pure reconciliation service pairing operational receipts/shifts with bank settlements.
pub struct AcquiringReconciliationEngine;

impl AcquiringReconciliationEngine {
    /// Allocates receipts exclusively across all slips by descending evidence strength.
    pub fn match_receipts(
        evidence: &RegistryEvidence<'_>,
        receipts: &[FiscalReceipt],
    ) -> Result<Vec<Option<ReceiptLink>>, AcquiringError> {
        let mut slip_ids = BTreeSet::new();
        let slips = &evidence.registry.slips;
        for slip in slips {
            slip_item_net(slip)?;
            if !slip_ids.insert(&slip.slip_id) {
                return Err(AcquiringError::InvalidSlip);
            }
        }
        let slip_refs: Vec<MatchReferences> = slips
            .iter()
            .map(|s| effective_refs(s, evidence.references))
            .collect();
        let mut links = vec![None; slips.len()];
        let mut pending = vec![true; slips.len()];
        let mut reserved = BTreeSet::new();
        for tier in [
            MatchRule::NetworkId,
            MatchRule::RetrievalReference,
            MatchRule::TerminalAuthorization,
            MatchRule::ShiftAmount,
        ] {
            let mut claims = BTreeMap::<&PrefixedUlid, Vec<(usize, bool)>>::new();
            for (i, slip) in slips.iter().enumerate().filter(|(i, _)| pending[*i]) {
                let refs = &slip_refs[i];
                for receipt in receipts.iter().filter(|r| {
                    &r.scope == evidence.scope
                        && r.date <= evidence.registry.settlement_date
                        && !reserved.contains(&r.id)
                        && (tier != MatchRule::ShiftAmount || r.gross == slip.gross_amount)
                        && rank(refs, &r.references) == Some(tier)
                }) {
                    claims
                        .entry(&receipt.id)
                        .or_default()
                        .push((i, receipt.gross == slip.gross_amount));
                }
            }
            let mut proposals = BTreeMap::new();
            for (id, claimants) in claims {
                reserved.insert(id);
                let unique = claimants.len() == 1;
                for (i, amounts_match) in claimants {
                    pending[i] = false;
                    let proposal = (unique && amounts_match).then_some(id);
                    proposals
                        .entry(i)
                        .and_modify(|previous| *previous = None)
                        .or_insert(proposal);
                }
            }
            for (i, id) in proposals {
                links[i] = id.map(|id| ReceiptLink {
                    slip_id: slips[i].slip_id.clone(),
                    receipt_id: id.clone(),
                    rule: tier,
                });
            }
        }
        Ok(links)
    }

    /// Reconciles a settled statement credit against registry evidence (when present)
    /// or falls back to bounded integer subset-sum shift matching only when no registry exists.
    pub fn reconcile(
        credit: &NormalizedStatementRow,
        registry: Option<&RegistryEvidence<'_>>,
        receipts: &[FiscalReceipt],
        shifts: &[ShiftCandidate],
    ) -> Result<SettlementMatch, AcquiringError> {
        if credit.expired
            || !credit.needs_posting()
            || !credit.entry.is_credit
            || credit.entry.amount.minor <= 0
        {
            return Ok(SettlementMatch::DiscrepancyHold);
        }
        let Some(evidence) = registry else {
            return Ok(
                match SubsetSumShiftSolver::solve(
                    &credit.scope,
                    credit.entry.booking_date,
                    credit.entry.amount.into(),
                    shifts,
                )? {
                    SubsetMatch::SubsetSumProvisional(ids) => {
                        SettlementMatch::SubsetSumProvisional(ids)
                    }
                    SubsetMatch::DiscrepancyHold => SettlementMatch::DiscrepancyHold,
                },
            );
        };
        if evidence.scope != &credit.scope
            || evidence.registry.settlement_date != credit.entry.booking_date
            || evidence.registry.slips.is_empty()
        {
            return Ok(SettlementMatch::DiscrepancyHold);
        }
        let net = evidence
            .registry
            .slips
            .iter()
            .try_fold(Money::zero(credit.entry.amount.currency), |sum, slip| {
                Ok::<_, AcquiringError>(sum.checked_add(slip_item_net(slip)?)?)
            })?;
        if net != credit.entry.amount {
            return Ok(SettlementMatch::DiscrepancyHold);
        }
        let links = Self::match_receipts(evidence, receipts)?;
        Ok(match links.into_iter().collect::<Option<Vec<_>>>() {
            Some(links) => SettlementMatch::Reconciled {
                settlement_tx_id: credit.id.clone(),
                links,
            },
            None => SettlementMatch::DiscrepancyHold,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dedup::StatementDedup;
    use crate::domain::{NormalizedStatementEntry, StatementEntryStatus};
    use aifina_core::{CurrencyCode, OrgId, WireMoney};

    #[test]
    fn acquiring_reconciliation_and_subset_sum_work() -> Result<(), Box<dyn std::error::Error>> {
        let ccy = CurrencyCode::parse("XTS")?;
        let amount = |minor| Money::new(minor, ccy);
        let id = |n| PrefixedUlid::from_parts("doc", 0, 0, n);
        let date = BusinessDate::parse("2026-03-02")?;
        let scope = StatementScope {
            org: OrgId::from_parts(0, 0, 1),
            account: id(1)?,
        };
        let entry = NormalizedStatementEntry {
            external_entry_id: "settlement-1".into(),
            provider_tx_id_mutable: false,
            rail_code: Some("card_acquiring".into()),
            rail_reference: None,
            rrn: None,
            status: StatementEntryStatus::PostedSettled,
            booking_date: date,
            amount: amount(95)?,
            is_credit: true,
            counterparty_name: String::new(),
            counterparty_tax_id: None,
            counterparty_account: None,
            purpose: String::new(),
            occurrence_seq: 0,
            country_ext_jcs: None,
        };
        let tx = id(2)?;
        let rows = StatementDedup::merge(&scope, &[], &[entry], || tx.clone())?;
        let credit = rows.first().ok_or("missing settled row")?;
        let slip = AcquiringSlipItem {
            slip_id: "0001".into(),
            rail_code: "card".into(),
            gross_amount: amount(100)?,
            fee_amount: amount(5)?,
            tax_rate_nano: 0,
            network_id: Some("NET-0001".into()),
            rrn: Some("0002".into()),
            authorization_code: Some("0003".into()),
            terminal_id: Some("TERM-1".into()),
            shift_ref: Some("SH-1".into()),
        };
        let registry = AcquiringSlipBatch {
            settlement_date: date,
            slips: vec![slip],
        };
        let refs = BTreeMap::new();
        let evidence = RegistryEvidence {
            scope: &scope,
            registry: &registry,
            references: &refs,
        };
        let receipt = FiscalReceipt {
            scope: scope.clone(),
            id: id(3)?,
            date,
            gross: amount(100)?,
            references: MatchReferences {
                network_id: Some("NET-0001".into()),
                rrn: Some("0002".into()),
                authorization: Some("0003".into()),
                terminal: Some("TERM-1".into()),
                shift: Some("SH-1".into()),
            },
        };
        let matched = AcquiringReconciliationEngine::reconcile(
            credit,
            Some(&evidence),
            std::slice::from_ref(&receipt),
            &[],
        )?;
        assert_eq!(
            matched,
            SettlementMatch::Reconciled {
                settlement_tx_id: tx,
                links: vec![ReceiptLink {
                    slip_id: "0001".into(),
                    receipt_id: id(3)?,
                    rule: MatchRule::NetworkId,
                }],
            }
        );

        // Missing registry falls back to exact integer subset-sum over open shifts.
        let shifts = vec![
            ShiftCandidate {
                scope: scope.clone(),
                shift_id: id(4)?,
                closed_on: date.checked_add_days(-4)?,
                net: WireMoney::new(60, ccy),
            },
            ShiftCandidate {
                scope,
                shift_id: id(5)?,
                closed_on: date,
                net: WireMoney::new(35, ccy),
            },
        ];
        assert_eq!(
            AcquiringReconciliationEngine::reconcile(credit, None, &[], &shifts)?,
            SettlementMatch::SubsetSumProvisional(vec![id(4)?, id(5)?])
        );
        Ok(())
    }
}
