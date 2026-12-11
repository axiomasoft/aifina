//! Pure host-side snapshot DTOs for Art. 170 p. 4 / 4.1 separate-VAT WASM evaluation.

/// CoA role codes supplied from signed `.atcp` `coa_profile.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Art170CoaProfile {
    /// Output/payable VAT settlement account.
    pub vat_payable: String,
    /// Shared input VAT overhead pool account.
    pub vat_input_overhead: String,
    /// Fixed-asset input VAT account.
    pub vat_input_os: String,
    /// Optional intangible-asset input VAT account.
    pub vat_input_nma: Option<String>,
    /// Default cost adjustment target account.
    pub cost_adjustment_default: String,
}

/// Pinned organizational policy flags supplied by the trusted host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Art170Policy {
    /// Whether the statutory de-minimis expense barrier rule is enabled.
    pub apply_5pct_rule: bool,
    /// When true, general overhead expenses split by shipment revenue instead of direct expenses.
    pub overhead_expense_split_by_shipment: bool,
    /// When true, OS/NMA acquired in month 1 or 2 uses that month's revenue share.
    pub os_monthly_proportion: bool,
    /// Explicit pinned policy allowance for zero expense base when shared VAT pool is non-zero.
    pub allow_zero_expense_base: bool,
    /// Explicit pinned policy allowance for zero revenue base (routes shared VAT pool to cost).
    pub allow_zero_revenue_base: bool,
}

/// Quarterly expense buckets excluding VAT (`minor` units).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarterlyExpensesExVat {
    /// Direct expenses for taxable operations.
    pub direct_taxable_minor: i64,
    /// Direct expenses for VAT-exempt operations.
    pub direct_exempt_minor: i64,
    /// General overhead expenses shared across taxable and exempt operations.
    pub general_overhead_minor: i64,
}

/// Monthly shipment totals for OS/NMA monthly proportion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthlyShipment {
    /// Month ordinal within the quarter (`1`, `2`, or `3`).
    pub month: u8,
    /// Taxable shipment revenue excluding VAT.
    pub taxable_minor: i64,
    /// Exempt shipment revenue excluding VAT.
    pub exempt_minor: i64,
}

/// Quarterly shipment totals excluding VAT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarterlyShipmentsExVat {
    /// Taxable shipments.
    pub taxable_rf_and_art148_minor: i64,
    /// Exempt shipments.
    pub exempt_art149_minor: i64,
    /// Optional monthly breakdown for OS/NMA in months 1 and 2.
    pub monthly_breakdown: Vec<MonthlyShipment>,
}

/// Input VAT pool classification on account 19.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Account19Pool {
    /// Directly attributable to taxable operations.
    DirectTaxable,
    /// Directly attributable to exempt operations.
    DirectExempt,
    /// Shared overhead input VAT subject to the de-minimis barrier or shipment proportion.
    SharedOverhead,
}

/// Single account-19 input VAT item included in the quarterly batch snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account19Item {
    /// Stable entry/document identifier.
    pub entry_id: String,
    /// Pool classification.
    pub pool: Account19Pool,
    /// Month ordinal within quarter (`1..=3`).
    pub month_in_quarter: u8,
    /// True for fixed/intangible assets eligible for monthly proportion in months 1-2.
    pub is_os_nma: bool,
    /// True specifically for intangible assets when `input_vat_account` is omitted.
    pub is_nma: bool,
    /// Input VAT amount in minor units (`>= 0`).
    pub vat_minor: i64,
    /// Optional explicit input VAT account code.
    pub input_vat_account: Option<String>,
    /// Target cost account from pinned profile.
    pub target_cost_account: String,
}

/// Prefetched quarterly batch snapshot for `ru.vat.art170_5pct`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Art170BatchSnapshot {
    /// Quarter key (`YYYY-Q1..Q4`).
    pub period: String,
    /// Deduction mode (`FULL_CREDIT`, `PROPORTIONAL_CREDIT`, `NO_CREDIT`).
    pub deduction_mode: String,
    /// De-minimis barrier numerator from `.atcp`.
    pub barrier_ppm: i64,
    /// PPM denominator scale from `.atcp`.
    pub ppm_scale: i64,
    /// Share scale from `.atcp`.
    pub share_nano_scale: i64,
    /// Explicit rounding mode string from `.atcp`.
    pub rounding_mode: String,
    /// CoA role mapping from `.atcp`.
    pub coa_profile: Art170CoaProfile,
    /// Pinned organizational policy flags.
    pub policy: Art170Policy,
    /// Quarterly expenses ex-VAT.
    pub quarterly_expenses_ex_vat: QuarterlyExpensesExVat,
    /// Quarterly shipments ex-VAT.
    pub quarterly_shipments_ex_vat: QuarterlyShipmentsExVat,
    /// Input VAT items on account 19.
    pub account19_items: Vec<Account19Item>,
}

/// Per-item split outcome preserving `deductible_minor + to_cost_minor == item.vat_minor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Art170ItemSplit {
    /// Entry identifier.
    pub entry_id: String,
    /// Deductible VAT routed to payable VAT account.
    pub deductible_minor: i64,
    /// Non-deductible VAT routed to `target_cost_account` in both BU and NU.
    pub to_cost_minor: i64,
    /// Resolved credit input VAT account code.
    pub input_vat_account: String,
    /// Target cost account code.
    pub target_cost_account: String,
}

/// Deterministic Art. 170 evaluation result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Art170Outcome {
    /// Display ratio of exempt expenses in `ppm_scale` units.
    pub ratio_exempt_ppm: i64,
    /// Allocated share of general overhead expenses attributable to exempt operations.
    pub allocated_ohr_exempt_minor: i64,
    /// Exact `i128` cross-multiplied barrier result AND policy enablement.
    pub is_within_5pct_barrier: bool,
    /// Quarterly deductible shipment share scaled by `share_nano_scale`.
    pub deductible_share_nano: i64,
    /// Total account-19 VAT pool across all items.
    pub pool_19_total_minor: i64,
    /// Shared-overhead subset of the pool.
    pub shared_pool_minor: i64,
    /// Deductible portion of the shared pool.
    pub shared_deducted_minor: i64,
    /// Non-deductible portion of the shared pool.
    pub shared_to_cost_minor: i64,
    /// Total VAT routed to deduction.
    pub vat_deducted_minor: i64,
    /// Total VAT routed to cost/asset value (BU and NU synced).
    pub vat_to_cost_minor: i64,
    /// Per-item split details.
    pub item_splits: Vec<Art170ItemSplit>,
}
