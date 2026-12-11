//! Period controls supplementing the object-level ledger precheck.

pub use aifina_ledger::ports::month_close::controls::Reconciliation;

fn differs(pair: Reconciliation) -> bool {
    pair.ledger_minor != pair.control_minor
}

pub use aifina_ledger::ports::month_close::controls::LedgerControls;

pub(super) fn checks(
    facts: &LedgerControls,
    policy: &super::mc_predicates_16_to_26_tax_pack_bridge::Policy,
) -> [(&'static str, bool, &'static str); 11] {
    [
        (
            "MC-01",
            facts.off_balance_imbalance_minor != 0,
            "off-balance trial balance mismatch",
        ),
        (
            "MC-03",
            facts.inverted_liabilities > 0,
            "inverted liability balance",
        ),
        (
            "MC-05",
            facts.acquiring_age_days > policy.acquiring_days,
            "unsettled acquiring batch",
        ),
        (
            "MC-06",
            facts.suspense_balance_minor != 0 || facts.unmapped_lines > 0,
            "unresolved suspense postings",
        ),
        (
            "MC-07",
            facts.cash_limit_excess_minor > 0,
            "cash limit exceeded",
        ),
        (
            "MC-10",
            differs(facts.open_items),
            "open items differ from control accounts",
        ),
        ("MC-11", differs(facts.payroll), "payroll control mismatch"),
        (
            "MC-12",
            differs(facts.doubtful_debt),
            "allowance differs from aging schedule",
        ),
        (
            "MC-13",
            facts.supplier_advance_days > policy.supplier_days,
            "stale supplier advance",
        ),
        (
            "MC-14",
            facts.overdue_staff_advances > 0,
            "overdue accountable advance",
        ),
        (
            "MC-15",
            facts.debt_age_days > policy.limitations_days,
            "debt beyond limitation period",
        ),
    ]
}
