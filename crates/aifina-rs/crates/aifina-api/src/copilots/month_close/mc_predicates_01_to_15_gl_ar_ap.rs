//! Period controls supplementing the object-level ledger precheck.

/// Totals from two independent sources in the same functional currency and period.
#[derive(Clone, Copy, Default)]
pub struct Reconciliation {
    /// Booked amount in minor units.
    pub ledger_minor: i64,
    /// Independently calculated control amount in minor units.
    pub control_minor: i64,
}

impl Reconciliation {
    pub(super) fn differs(self) -> bool {
        self.ledger_minor != self.control_minor
    }
}

/// Additional period facts. Aging is measured at the close date.
#[cfg_attr(test, derive(Default))]
pub struct LedgerControls {
    /// Debit less credit in the off-balance book, kept separate from the GL.
    pub off_balance_imbalance_minor: i64,
    /// Passive accounts with inverted closing balances.
    pub inverted_liabilities: u32,
    /// Age of the oldest unsettled acquiring batch.
    pub acquiring_age_days: u32,
    /// Suspense balance and number of unmapped lines.
    pub suspense_balance_minor: i64,
    /// Number of unmapped lines, including zero-value lines.
    pub unmapped_lines: u32,
    /// Largest excess over the approved cash limit.
    pub cash_limit_excess_minor: u64,
    /// Open items against their GL control accounts.
    pub open_items: Reconciliation,
    /// Payroll register against the GL.
    pub payroll: Reconciliation,
    /// Booked allowance against the requirement from the aging schedule.
    pub doubtful_debt: Reconciliation,
    /// Age of the oldest supplier advance awaiting delivery.
    pub supplier_advance_days: u32,
    /// Accountable advances overdue against their individual due dates.
    pub overdue_staff_advances: u32,
    /// Age of the oldest collectible debt without a limitations reset.
    pub debt_age_days: u32,
}

impl LedgerControls {
    pub(super) fn checks(
        &self,
        policy: &super::mc_predicates_16_to_26_tax_pack_bridge::Policy,
    ) -> [(&'static str, bool, &'static str); 11] {
        [
            (
                "MC-01",
                self.off_balance_imbalance_minor != 0,
                "off-balance trial balance mismatch",
            ),
            (
                "MC-03",
                self.inverted_liabilities > 0,
                "inverted liability balance",
            ),
            (
                "MC-05",
                self.acquiring_age_days > policy.acquiring_days,
                "unsettled acquiring batch",
            ),
            (
                "MC-06",
                self.suspense_balance_minor != 0 || self.unmapped_lines > 0,
                "unresolved suspense postings",
            ),
            (
                "MC-07",
                self.cash_limit_excess_minor > 0,
                "cash limit exceeded",
            ),
            (
                "MC-10",
                self.open_items.differs(),
                "open items differ from control accounts",
            ),
            ("MC-11", self.payroll.differs(), "payroll control mismatch"),
            (
                "MC-12",
                self.doubtful_debt.differs(),
                "allowance differs from aging schedule",
            ),
            (
                "MC-13",
                self.supplier_advance_days > policy.supplier_days,
                "stale supplier advance",
            ),
            (
                "MC-14",
                self.overdue_staff_advances > 0,
                "overdue accountable advance",
            ),
            (
                "MC-15",
                self.debt_age_days > policy.limitations_days,
                "debt beyond limitation period",
            ),
        ]
    }
}
