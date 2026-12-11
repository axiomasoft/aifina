//! Closing schedules and financial statement controls.

pub use aifina_ledger::ports::month_close::controls::StatementControls;

pub(super) fn checks(
    facts: &StatementControls,
    december: bool,
    policy: &super::mc_predicates_16_to_26_tax_pack_bridge::Policy,
) -> [(&'static str, bool, &'static str); 10] {
    let flux = facts.pnl_lines.iter().any(|line| {
        let change = u128::from(line.ledger_minor.abs_diff(line.control_minor));
        change > 0
            && change * 100
                >= u128::from(line.control_minor.unsigned_abs()) * u128::from(policy.flux_percent)
    });
    [
        (
            "MC-27",
            facts.missing_depreciation > 0,
            "incomplete depreciation schedule",
        ),
        (
            "MC-28",
            facts.incomplete_leases > 0,
            "incomplete lease charges",
        ),
        (
            "MC-29",
            facts.commissioned_capex_days > policy.capex_days,
            "commissioned asset still under construction",
        ),
        (
            "MC-30",
            facts.fx_exceptions > 0,
            "invalid currency revaluation",
        ),
        (
            "MC-31",
            facts.missing_accruals > 0,
            "incomplete releases or provisions",
        ),
        (
            "MC-32",
            facts.open_cost_accounts > 0,
            "cost accounts or work in progress unresolved",
        ),
        (
            "MC-33",
            facts.open_result_accounts > 0 || december && facts.pending_annual_transfer,
            "period result not closed",
        ),
        (
            "MC-34",
            facts.identity_residual_minor.unsigned_abs() > 1,
            "deferred tax identity mismatch",
        ),
        (
            "MC-35",
            facts.bridge_residual_minor != 0,
            "unexplained reconciliation bridge",
        ),
        (
            "MC-36",
            flux || december && facts.annual_exceptions > 0,
            "period flux or annual statement exception",
        ),
    ]
}
