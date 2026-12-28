//! Fiscal receipt allocation and statement credit reconciliation delegating to
//! [`erp_sdk_banking::acquiring::reconciliation_engine`].

use std::collections::BTreeMap;

use erp_sdk_banking::{
    acquiring::reconciliation_engine::{
        AcquiringReconciliationEngine as CoreEngine, RegistryEvidence as CoreRegistryEvidence,
    },
    domain::{AcquiringSlipBatch, AcquiringSlipItem},
};
use aifina_ports::{AcquiringSlip, AcquiringSlipRegistry};

use crate::dedup::{StatementRow, StatementScope, row_to_normalized};

use super::{AcquiringError, subset_sum_solver::ShiftCandidate};

pub use erp_sdk_banking::acquiring::reconciliation_engine::{
    FiscalReceipt, MatchReferences, MatchRule, ReceiptLink, SettlementMatch,
};

/// Register plus references supplied by the acquirer beyond the base port DTO.
pub struct RegistryEvidence<'a> {
    /// Scope in which the provider registry was imported.
    pub scope: &'a StatementScope,
    /// Unmodified base port DTO.
    pub registry: &'a AcquiringSlipRegistry,
    /// Enrichment keyed by the provider slip ID.
    pub references: &'a BTreeMap<String, MatchReferences>,
}

fn to_batch(registry: &AcquiringSlipRegistry) -> AcquiringSlipBatch {
    AcquiringSlipBatch {
        settlement_date: registry.settlement_date,
        slips: registry
            .slips
            .iter()
            .map(|s: &AcquiringSlip| AcquiringSlipItem {
                slip_id: s.slip_id.clone(),
                rail_code: if s.is_sbp {
                    "sbp".to_owned()
                } else {
                    "card".to_owned()
                },
                gross_amount: s.gross_amount,
                fee_amount: s.fee_amount,
                tax_rate_nano: s.vat_rate_nano,
                network_id: None,
                rrn: None,
                authorization_code: None,
                terminal_id: None,
                shift_ref: None,
            })
            .collect(),
    }
}

/// Pure application service delegating to [`erp_sdk_banking::AcquiringReconciliationEngine`].
pub struct AcquiringReconciliationEngine;

impl AcquiringReconciliationEngine {
    /// Resolve receipt references by priority across the entire batch.
    pub fn match_receipts(
        evidence: &RegistryEvidence<'_>,
        receipts: &[FiscalReceipt],
    ) -> Result<Vec<Option<ReceiptLink>>, AcquiringError> {
        let batch = to_batch(evidence.registry);
        let core_evidence = CoreRegistryEvidence {
            scope: evidence.scope,
            registry: &batch,
            references: evidence.references,
        };
        CoreEngine::match_receipts(&core_evidence, receipts)
    }

    /// Use complete registry evidence when present; fall back to subset-sum only when absent.
    pub fn reconcile(
        credit: &StatementRow,
        registry: Option<&RegistryEvidence<'_>>,
        receipts: &[FiscalReceipt],
        shifts: &[ShiftCandidate],
    ) -> Result<SettlementMatch, AcquiringError> {
        let normalized_credit = row_to_normalized(credit);
        match registry {
            Some(evidence) => {
                let batch = to_batch(evidence.registry);
                let core_evidence = CoreRegistryEvidence {
                    scope: evidence.scope,
                    registry: &batch,
                    references: evidence.references,
                };
                CoreEngine::reconcile(&normalized_credit, Some(&core_evidence), receipts, shifts)
            }
            None => CoreEngine::reconcile(&normalized_credit, None, receipts, shifts),
        }
    }
}

use aifina_ports::tabular::{ParsedAcquiringRegistry, SlipEvidence};

/// Typed fiscal facts by immutable receipt identity. Legacy evidence stays absent.
pub type ReceiptEvidence = BTreeMap<String, SlipEvidence>;

fn eligible(a: &SlipEvidence, b: &SlipEvidence, left: &str, right: &str) -> bool {
    if !a.valid(left) || !b.valid(right) || a.channel != b.channel || a.operation != b.operation {
        return false;
    }
    if a.namespace.is_some() && b.namespace.is_some() {
        return a.namespace == b.namespace && left == right;
    }
    if a.terminal.is_none() || a.terminal != b.terminal {
        return false;
    }
    if a.rrn.is_some() && b.rrn.is_some() {
        return a.rrn == b.rrn;
    }
    a.authorization.is_some()
        && a.authorization == b.authorization
        && a.timestamp_ms.abs_diff(b.timestamp_ms) <= 120_000
}

fn references(id: &str, item: Option<&SlipEvidence>) -> MatchReferences {
    MatchReferences {
        network_id: (!id.is_empty()).then(|| id.to_owned()),
        terminal: item.and_then(|e| e.terminal.clone()),
        authorization: item.and_then(|e| e.authorization.clone()),
        rrn: item.and_then(|e| e.rrn.clone()),
        shift: None,
    }
}

impl AcquiringReconciliationEngine {
    /// Qualify each edge before SDK ranking. Ambiguity or duplicate consumption
    /// holds the entire register, including previously matched rows.
    pub fn allocate(
        scope: &StatementScope,
        file: &ParsedAcquiringRegistry,
        receipts: &[FiscalReceipt],
        facts: &ReceiptEvidence,
    ) -> Result<Option<Vec<ReceiptLink>>, AcquiringError> {
        let mut claimed = std::collections::BTreeSet::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut links = Vec::new();
        for slip in &file.registry.slips {
            let id = &slip.slip_id;
            let left = file
                .network_ids
                .get(id)
                .ok_or(AcquiringError::InvalidSlip)?;
            let item = file.evidence_v2.get(id);
            if !seen.insert(id)
                || item.is_some_and(|e| {
                    !e.valid(left) || e.operation_date > file.registry.settlement_date
                })
            {
                return Err(AcquiringError::InvalidSlip);
            }
            let candidates: Vec<_> = receipts
                .iter()
                .filter_map(|r| {
                    if r.gross != slip.gross_amount || &r.scope != scope {
                        return None;
                    }
                    let right = r.references.network_id.as_deref().unwrap_or_default();
                    let other = facts.get(r.id.as_str());
                    let ok = match (item, other) {
                        (Some(a), Some(b)) => eligible(a, b, left, right),
                        (None, None) => !left.trim().is_empty() && left == right,
                        _ => false,
                    };
                    ok.then(|| FiscalReceipt {
                        references: references(right, other),
                        ..r.clone()
                    })
                })
                .collect();
            let registry = AcquiringSlipRegistry {
                settlement_date: file.registry.settlement_date,
                slips: vec![slip.clone()],
            };
            let evidence = RegistryEvidence {
                scope,
                registry: &registry,
                references: &BTreeMap::from([(id.clone(), references(left, item))]),
            };
            let Some(link) = Self::match_receipts(&evidence, &candidates)?
                .pop()
                .flatten()
            else {
                return Ok(None);
            };
            if !claimed.insert(link.receipt_id.clone()) {
                return Ok(None);
            }
            links.push(link);
        }
        Ok((!links.is_empty()).then_some(links))
    }
}

/// Signed register payout. An unpaid deficit is a negative balance to bring
/// forward, never a bank debit. Every input is bounded by an i64, so the sum
/// of these nine terms cannot overflow i128.
pub fn payout(gross: i64, fee: i64, adjustments: [i64; 7]) -> Result<(i64, i64), AcquiringError> {
    let [
        refunds,
        disputes,
        recovered,
        hold,
        release,
        incoming,
        outgoing,
    ] = adjustments.map(i128::from);
    if gross < 0 || fee < 0 || adjustments[..5].iter().any(|a| *a < 0) {
        return Err(AcquiringError::InvalidSlip);
    }
    let balance = [
        -refunds,
        -disputes,
        recovered,
        -hold,
        release,
        incoming,
        -i128::from(fee),
    ]
    .into_iter()
    .try_fold(i128::from(gross), i128::checked_add)
    .ok_or(AcquiringError::Money(aifina_core::MoneyError::Overflow))?;
    let narrow =
        |n| i64::try_from(n).map_err(|_| AcquiringError::Money(aifina_core::MoneyError::Overflow));
    if balance < 0 && outgoing == 0 {
        return Ok((0, narrow(balance)?));
    }
    if outgoing < 0 && outgoing != balance || balance < outgoing {
        return Err(AcquiringError::InvalidSlip);
    }
    Ok((narrow(balance - outgoing)?, narrow(outgoing)?))
}
