//! Snapshot types and strict JCS parser for Art. 170 p. 4 / 4.1 separate-VAT evaluation.

#![forbid(unsafe_code)]

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::json::{
    JObj, JVal, as_obj, opt_bool, opt_str, parse_json, req_arr, req_bool, req_i64, req_minor_str,
    req_obj, req_str,
};
use crate::math::PackErr;

/// CoA role codes supplied from signed `.atcp` `coa_profile.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Art170CoaProfile {
    /// Output/payable VAT settlement account.
    pub vat_payable: String,
    /// Shared input VAT overhead pool account.
    pub vat_input_overhead: String,
    /// Fixed-asset input VAT account.
    pub vat_input_os: String,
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

/// Monthly shipment totals for OS/NMA monthly proportion (Art. 170 p. 4.1 sub. 1).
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
    /// Taxable shipments (RF + Art. 148).
    pub taxable_rf_and_art148_minor: i64,
    /// Exempt shipments (Art. 149).
    pub exempt_art149_minor: i64,
    /// Optional monthly breakdown for OS/NMA in months 1 and 2.
    pub monthly_breakdown: Vec<MonthlyShipment>,
}

/// Input VAT pool classification on account 19.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Account19Pool {
    /// Directly attributable to taxable operations.
    DirectTaxable,
    /// Directly attributable to exempt operations (NEVER deductible, always to cost).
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
    /// Input VAT amount in minor units (`>= 0`).
    pub vat_minor: i64,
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
    /// Target cost account code.
    pub target_cost_account: String,
}

/// Deterministic Art. 170 evaluation result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Art170Outcome {
    /// Display ratio of exempt expenses in `ppm_scale` units (rounded explicitly).
    pub ratio_exempt_ppm: i64,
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

/// Parses a canonical JCS batch snapshot into [`Art170BatchSnapshot`].
pub fn parse_snapshot(batch_jcs: &str) -> Result<Art170BatchSnapshot, PackErr> {
    let root_val = parse_json(batch_jcs)?;
    let root = as_obj(&root_val, "root")?;
    let coa = req_obj(root, "coa_profile")?;
    let pol = req_obj(root, "policy")?;
    let exp = req_obj(root, "quarterly_expenses_ex_vat")?;
    let shp = req_obj(root, "quarterly_shipments_ex_vat")?;
    let mut monthly = Vec::new();
    if let Some(JVal::Array(arr)) = shp.get("monthly_breakdown") {
        for item in arr {
            let m = as_obj(item, "monthly_breakdown[]")?;
            let mo = u8::try_from(req_i64(m, "month")?)
                .map_err(|_| PackErr::invalid("invalid month ordinal"))?;
            if !(1..=3).contains(&mo) {
                return Err(PackErr::invalid("month must be 1..=3"));
            }
            monthly.push(MonthlyShipment {
                month: mo,
                taxable_minor: req_minor_str(m, "taxable_minor")?,
                exempt_minor: req_minor_str(m, "exempt_minor")?,
            });
        }
    }
    let mut items = Vec::new();
    for raw in req_arr(root, "account19_items")? {
        items.push(parse_item(as_obj(raw, "account19_items[]")?)?);
    }
    Ok(Art170BatchSnapshot {
        period: req_str(root, "period")?.to_string(),
        deduction_mode: req_str(root, "deduction_mode")?.to_string(),
        barrier_ppm: req_i64(root, "barrier_ppm")?,
        ppm_scale: req_i64(root, "ppm_scale")?,
        share_nano_scale: req_i64(root, "share_nano_scale")?,
        rounding_mode: req_str(root, "rounding_mode")?.to_string(),
        coa_profile: Art170CoaProfile {
            vat_payable: req_str(coa, "vat_payable")?.to_string(),
            vat_input_overhead: req_str(coa, "vat_input_overhead")?.to_string(),
            vat_input_os: req_str(coa, "vat_input_os")?.to_string(),
            cost_adjustment_default: opt_str(coa, "cost_adjustment_default")?
                .unwrap_or("26")
                .to_string(),
        },
        policy: Art170Policy {
            apply_5pct_rule: req_bool(pol, "apply_5pct_rule")?,
            overhead_expense_split_by_shipment: opt_bool(
                pol,
                "overhead_expense_split_by_shipment",
                false,
            )?,
            os_monthly_proportion: opt_bool(pol, "os_monthly_proportion", true)?,
            allow_zero_expense_base: opt_bool(pol, "allow_zero_expense_base", false)?,
            allow_zero_revenue_base: opt_bool(pol, "allow_zero_revenue_base", false)?,
        },
        quarterly_expenses_ex_vat: QuarterlyExpensesExVat {
            direct_taxable_minor: req_minor_str(exp, "direct_taxable_minor")?,
            direct_exempt_minor: req_minor_str(exp, "direct_exempt_minor")?,
            general_overhead_minor: req_minor_str(exp, "general_overhead_minor")?,
        },
        quarterly_shipments_ex_vat: QuarterlyShipmentsExVat {
            taxable_rf_and_art148_minor: req_minor_str(shp, "taxable_rf_and_art148_minor")?,
            exempt_art149_minor: req_minor_str(shp, "exempt_art149_minor")?,
            monthly_breakdown: monthly,
        },
        account19_items: items,
    })
}

fn parse_item(m: &JObj) -> Result<Account19Item, PackErr> {
    let pool = match req_str(m, "pool")? {
        "DIRECT_TAXABLE" => Account19Pool::DirectTaxable,
        "DIRECT_EXEMPT" => Account19Pool::DirectExempt,
        "SHARED_OVERHEAD" => Account19Pool::SharedOverhead,
        other => return Err(PackErr::invalid(alloc::format!("unknown pool `{other}`"))),
    };
    let month_in_quarter = u8::try_from(req_i64(m, "month_in_quarter")?)
        .map_err(|_| PackErr::invalid("invalid month_in_quarter"))?;
    if !(1..=3).contains(&month_in_quarter) {
        return Err(PackErr::invalid("month_in_quarter must be 1..=3"));
    }
    Ok(Account19Item {
        entry_id: req_str(m, "entry_id")?.to_string(),
        pool,
        month_in_quarter,
        is_os_nma: req_bool(m, "is_os_nma")?,
        vat_minor: req_minor_str(m, "vat_minor")?,
        target_cost_account: req_str(m, "target_cost_account")?.to_string(),
    })
}
