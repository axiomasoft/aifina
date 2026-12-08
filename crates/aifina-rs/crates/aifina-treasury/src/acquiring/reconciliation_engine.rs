//! Fiscal receipt allocation followed by statement credit reconciliation.
use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{BusinessDate, Money, PrefixedUlid};
use aifina_ports::{AcquiringSlip, AcquiringSlipRegistry};

use crate::dedup::{StatementRow, StatementScope};

use super::{
    AcquiringError, slip_net,
    subset_sum_solver::{ShiftCandidate, SubsetMatch, SubsetSumShiftSolver},
};

/// Provider evidence shared by fiscal receipts and register rows.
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
    /// Terminal's shift identifier.
    pub shift: Option<String>,
}

/// Fiscal evidence for a sale paid electronically.
#[derive(Debug, Clone)]
pub struct FiscalReceipt {
    /// Source bank account and organization.
    pub scope: StatementScope,
    /// Fiscal source document.
    pub id: PrefixedUlid,
    /// Business date of sale.
    pub date: BusinessDate,
    /// Gross electronic tender.
    pub gross: Money,
    /// Network and terminal references.
    pub references: MatchReferences,
}

/// Register plus references supplied by the acquirer beyond the base port DTO.
pub struct RegistryEvidence<'a> {
    /// Scope in which the provider registry was imported.
    pub scope: &'a StatementScope,
    /// Unmodified base port DTO.
    pub registry: &'a AcquiringSlipRegistry,
    /// Enrichment keyed by the provider slip ID.
    pub references: &'a BTreeMap<String, MatchReferences>,
}

/// Receipt evidence used to identify one slip, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchRule {
    /// Stable network transaction.
    NetworkId,
    /// Retrieval reference.
    RetrievalReference,
    /// Authorization in the same terminal.
    TerminalAuthorization,
    /// Unique amount at the same terminal and shift.
    ShiftAmount,
}

fn same(a: &Option<String>, b: &Option<String>) -> bool {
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
    if !same(&a.terminal, &b.terminal) {
        return None;
    }
    if a.authorization.is_some() && b.authorization.is_some() {
        return same(&a.authorization, &b.authorization)
            .then_some(MatchRule::TerminalAuthorization);
    }
    same(&a.shift, &b.shift).then_some(MatchRule::ShiftAmount)
}

/// Evidence for each register slip. Only unique, exclusive receipt links survive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiptLink {
    /// Provider slip reference.
    pub slip_id: String,
    /// Fiscal receipt allocated to the slip.
    pub receipt_id: PrefixedUlid,
    /// Strongest matching tier.
    pub rule: MatchRule,
}

/// Only a fully reconciled registry can authorize final settlement posting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettlementMatch {
    /// All slips are linked and the net matches the posted bank credit.
    Reconciled {
        /// Durable identity from StatementDedupEngine.
        settlement_tx_id: PrefixedUlid,
        /// Unique receipt links in registry order.
        links: Vec<ReceiptLink>,
    },
    /// Missing registry, unique inferred shifts awaiting confirmation.
    SubsetSumProvisional(Vec<PrefixedUlid>),
    /// No accounting effect.
    DiscrepancyHold,
}

/// Pure application service. Reconciliation consumes a deduplicated statement row.
pub struct AcquiringReconciliationEngine;

impl AcquiringReconciliationEngine {
    /// Resolve receipt references by priority across the entire batch. A receipt
    /// is allocated at most once, even when two slips carry the same reference.
    pub fn match_receipts(
        evidence: &RegistryEvidence<'_>,
        receipts: &[FiscalReceipt],
    ) -> Result<Vec<Option<ReceiptLink>>, AcquiringError> {
        let mut slip_ids = BTreeSet::new();
        let slips = &evidence.registry.slips;
        for slip in slips {
            slip_net(slip)?;
            if !slip_ids.insert(&slip.slip_id) {
                return Err(AcquiringError::InvalidSlip);
            }
        }
        let mut links = vec![None; slips.len()];
        let mut pending = vec![true; slips.len()];
        let mut reserved = BTreeSet::new();
        for tier in [
            MatchRule::NetworkId,
            MatchRule::RetrievalReference,
            MatchRule::TerminalAuthorization,
            MatchRule::ShiftAmount,
        ] {
            // Reserve all claims at this tier together; registry order cannot break a tie.
            let mut claims = BTreeMap::<&PrefixedUlid, Vec<(usize, bool)>>::new();
            for (i, slip) in slips.iter().enumerate().filter(|(i, _)| pending[*i]) {
                let Some(refs) = evidence.references.get(&slip.slip_id) else {
                    continue;
                };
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
                    // A second candidate or competing slip at the strongest tier requires review.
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

    /// Use complete registry evidence when present. Only a missing registry
    /// permits provisional shift inference.
    pub fn reconcile(
        credit: &StatementRow,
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
        let net = evidence.registry.slips.iter().try_fold(
            Money::zero(credit.entry.amount.currency),
            |sum, s: &AcquiringSlip| Ok::<_, AcquiringError>(sum.checked_add(slip_net(s)?)?),
        )?;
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
