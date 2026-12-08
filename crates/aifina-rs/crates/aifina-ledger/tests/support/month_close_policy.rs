//! Pinned statutory policy and CoA roles shared by month-close domain tests.

use aifina_core::{BusinessDate, RationalRate, RoundingMode};
use aifina_ledger::domain::periods::statutory_policy::{
    MonthCloseAccountRoles, PinnedMonthClosePolicy,
};

pub(crate) fn policy() -> PinnedMonthClosePolicy {
    let r = |n, d| RationalRate::new(n, d).unwrap_or_else(|_| unreachable!());
    PinnedMonthClosePolicy {
        force_period_cost_from: BusinessDate::parse("2026-01-01")
            .unwrap_or_else(|_| unreachable!()),
        direct_costing_enabled: false,
        vat_fallbacks: Default::default(),
        transit_max_business_days: 3,
        vat_barrier_threshold: r(5, 100),
        loss_carryforward_cap: r(50, 100),
        profit_tax_fb_rate: r(8, 100),
        profit_tax_rb_rate: r(17, 100),
        normative_fot_cap_rate: r(4, 100),
        normative_rev_cap_rate: r(1, 100),
        rounding: RoundingMode::HalfUp,
        special_tax_regime: false,
        pack_sha256: "a".repeat(64),
        rule_snapshot_hash: "b".repeat(64),
        roles: MonthCloseAccountRoles::from_pairs(&[
            ("fa_depreciation", "02.01"),
            ("intangible_amort", "05.01"),
            ("lease_interest", "76.07.5"),
            ("prepaid_expense", "97.21"),
            ("deferred_revenue", "98.01"),
            ("vacation_reserve", "96.01"),
            ("inventory", "41.01"),
            ("doubtful_debt", "63.01"),
            ("service_pool", "29.01"),
            ("auxiliary_pool", "23.01"),
            ("manufacturing_overhead", "25.01"),
            ("main_production", "20.01"),
            ("admin_overhead", "26"),
            ("selling_expense", "44.01"),
            ("revenue", "90.01.1"),
            ("cogs", "90.02.1"),
            ("selling_close", "90.07.1"),
            ("admin_close", "90.08.1"),
            ("sales_pnl_hub", "90.09"),
            ("other_income", "91.01"),
            ("other_expense", "91.02"),
            ("other_pnl_hub", "91.09"),
            ("profit_summary", "99.01.1"),
            ("special_regime_pnl", "99.01.2"),
            ("current_tax_expense", "99.02.Т"),
            ("deferred_tax_pnl", "99.02.О"),
            ("year_reformation_hub", "99.09"),
            ("profit_tax_payable", "68.04.1"),
            ("special_tax_payable", "68.12"),
            ("vat_payable", "68.02"),
            ("vat_input_pool", "19.04"),
            ("deferred_tax_asset", "09"),
            ("deferred_tax_liability", "77"),
            ("deferred_tax_oci", "83.09"),
            ("retained_earnings", "84.01"),
            ("uncovered_loss", "84.02"),
            ("cash_in_transit", "57.01"),
            ("tax_norm_clearing", "76.02"),
        ]),
    }
}
