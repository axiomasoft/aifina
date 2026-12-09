//! Closing schedules and financial statement controls.
use super::mc_predicates_01_to_15_gl_ar_ap::Reconciliation;

/// Period-end facts from the same authorized snapshot.
#[cfg_attr(test, derive(Default))]
pub struct StatementControls {
    /// Fixed and intangible assets with missing depreciation charges.
    pub missing_depreciation: u32,
    /// Leases with missing interest or right-of-use depreciation charges.
    pub incomplete_leases: u32,
    /// Oldest commissioned asset still carried in construction in progress.
    pub commissioned_capex_days: u32,
    /// Currency advances incorrectly revalued or eligible balances skipped.
    pub fx_exceptions: u32,
    /// Missing deferred releases or vacation provision adjustments.
    pub missing_accruals: u32,
    /// Unclosed cost accounts or unsupported work in progress.
    pub open_cost_accounts: u32,
    /// Unclosed sales and other income accounts.
    pub open_result_accounts: u32,
    /// Outstanding annual retained earnings transfer.
    pub pending_annual_transfer: bool,
    /// Residual in the three-channel deferred tax identity, in minor units.
    pub identity_residual_minor: i64,
    /// Unexplained management to statutory reconciliation amount.
    pub bridge_residual_minor: i64,
    /// Current and preceding period P&L totals for each comparable line.
    pub pnl_lines: Vec<Reconciliation>,
    /// Missing inventory or failed cross-form checks at year end.
    pub annual_exceptions: u32,
}

impl StatementControls {
    pub(super) fn checks(
        &self,
        december: bool,
        policy: &super::mc_predicates_16_to_26_tax_pack_bridge::Policy,
    ) -> [(&'static str, bool, &'static str); 10] {
        let flux = self.pnl_lines.iter().any(|line| {
            let change = u128::from(line.ledger_minor.abs_diff(line.control_minor));
            change > 0
                && change * 100
                    >= u128::from(line.control_minor.unsigned_abs())
                        * u128::from(policy.flux_percent)
        });
        [
            (
                "MC-27",
                self.missing_depreciation > 0,
                "incomplete depreciation schedule",
            ),
            (
                "MC-28",
                self.incomplete_leases > 0,
                "incomplete lease charges",
            ),
            (
                "MC-29",
                self.commissioned_capex_days > policy.capex_days,
                "commissioned asset still under construction",
            ),
            (
                "MC-30",
                self.fx_exceptions > 0,
                "invalid currency revaluation",
            ),
            (
                "MC-31",
                self.missing_accruals > 0,
                "incomplete releases or provisions",
            ),
            (
                "MC-32",
                self.open_cost_accounts > 0,
                "cost accounts or work in progress unresolved",
            ),
            (
                "MC-33",
                self.open_result_accounts > 0 || december && self.pending_annual_transfer,
                "period result not closed",
            ),
            (
                "MC-34",
                self.identity_residual_minor.unsigned_abs() > 1,
                "deferred tax identity mismatch",
            ),
            (
                "MC-35",
                self.bridge_residual_minor != 0,
                "unexplained reconciliation bridge",
            ),
            (
                "MC-36",
                flux || december && self.annual_exceptions > 0,
                "period flux or annual statement exception",
            ),
        ]
    }
}
