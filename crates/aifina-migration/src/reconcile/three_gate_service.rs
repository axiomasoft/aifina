//! Opening acceptance requires exact OSV parity, all seven seed proofs and economic-class approval.
use crate::{
    OlapError, OpenItemRow, OsvBalanceRow, ThreeGateReconReport,
    posting::{
        dual_000_opening_poster::OpeningPlan,
        seven_subledgers_seeder::{Subledger, SubledgerProof, prove_seeds},
    },
    run_3gate_reconciliation,
};
use std::collections::BTreeMap;

/// Complete opening acceptance evidence.
pub struct OpeningReconciliation {
    /// Combined invariant decision.
    pub passed: bool,
    /// Gate verdicts, including class approval and seed availability.
    pub gates: ThreeGateReconReport,
    /// Role-by-role seed evidence.
    pub subledgers: Vec<SubledgerProof>,
    /// Stable migration error codes, in validation order.
    pub blockers: Vec<&'static str>,
}

/// Verify an opening plan and the control and resulting OSVs in its functional currency.
pub fn reconcile_opening(
    plan: &OpeningPlan,
    control: &[OsvBalanceRow],
    status: &BTreeMap<String, String>,
    seeds: &BTreeMap<Subledger, Vec<OpenItemRow>>,
    usn_control: &[OsvBalanceRow],
) -> Result<OpeningReconciliation, OlapError> {
    let gl = plan.opening_osv();
    let subledgers = prove_seeds(status, seeds, control, usn_control)?;
    let open_items: Vec<_> = seeds
        .iter()
        .filter(|(k, _)| **k != Subledger::UsnPaidLots)
        .flat_map(|(_, rs)| rs.iter().cloned())
        .collect();
    let mut gates = run_3gate_reconciliation(&[plan.ledger_batch()?], control, &gl, &open_items)?;
    let mut blockers = vec![];
    if plan.class_mismatch {
        blockers.push("ERR_MIG_ECON_CLASS_MISMATCH");
    }
    // Opening entries are dated the day before cutover. At year end the
    // income, expense and profit accounts must have been closed.
    if plan.date.inner().month() == 12
        && plan.date.inner().day() == 31
        && gl.iter().any(|r| {
            matches!(r.account.split('.').next(), Some("90" | "91" | "99"))
                && (r.closing_debit_minor != 0 || r.closing_credit_minor != 0)
        })
    {
        blockers.push("MIG_REFORMATION_MISSING_BLOCKER");
    }
    if subledgers.iter().any(|p| !p.available) {
        blockers.push("MIG_SUBLEDGER_MISSING");
    }
    gates.gate2.passed &= blockers.is_empty();
    gates.gate3.passed &= subledgers.iter().all(|p| p.available && p.parity.passed);
    let passed = gates.gate1.passed && gates.gate2.passed && gates.gate3.passed;
    gates.passed = passed;
    Ok(OpeningReconciliation {
        passed,
        gates,
        subledgers,
        blockers,
    })
}
