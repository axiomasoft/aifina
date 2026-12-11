//! Fiscal receipt allocation and statement credit reconciliation delegating to
//! [`axioma_banking::acquiring::reconciliation_engine`].

use std::collections::BTreeMap;

use aifina_ports::{AcquiringSlip, AcquiringSlipRegistry};
use axioma_banking::{
    acquiring::reconciliation_engine::{
        AcquiringReconciliationEngine as CoreEngine, RegistryEvidence as CoreRegistryEvidence,
    },
    domain::{AcquiringSlipBatch, AcquiringSlipItem},
};

use crate::dedup::{StatementRow, StatementScope, row_to_normalized};

use super::{AcquiringError, subset_sum_solver::ShiftCandidate};

pub use axioma_banking::acquiring::reconciliation_engine::{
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

/// Pure application service delegating to [`axioma_banking::AcquiringReconciliationEngine`].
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
