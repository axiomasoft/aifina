//! Shared Stage 6V Art. 170 WASM batch builder and `ru_vat_separate_prop` projection bridge.
//!
//! Converts `MonthCloseDAG`'s `Vat170Input` + installed signed RU `.atcp` pack into a single
//! canonical JCS snapshot for `ru.vat.art170_5pct`, decodes the WASM component's output into
//! [`Vat170Plan`], and produces the matching [`RuVatSeparatePropRow`] for atomic persistence.

#![forbid(unsafe_code)]

use aifina_core::{
    CurrencyCode, JournalEntryId, Money, OrgId, PrefixedUlid, ProblemDetails, RoundingMode, TaxId,
    canonicalize_jcs_string,
};
use aifina_ledger::domain::month_close::inputs::Vat170Input;
use aifina_ledger::domain::month_close::stages_tax::Vat170Plan;
pub use aifina_pack_ru_wasm::vat::separate_5pct_types::Art170Outcome;
use aifina_pack_ru_wasm::vat::separate_5pct_types::{
    Account19Item, Account19Pool, Art170BatchSnapshot, Art170CoaProfile, Art170ItemSplit,
    Art170Policy, QuarterlyExpensesExVat, QuarterlyShipmentsExVat,
};
use serde_json::{Value, json};

use crate::ports::{RuVatPackConfig, RuVatSeparatePropRow};
use crate::vat::vat_books_1137_service::VatBooks1137Service;

fn bad(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.ledger.vat170_wasm_bridge", detail.to_string())
        .with_status(422)
}

fn rounding_wire(rm: RoundingMode) -> &'static str {
    match rm {
        RoundingMode::HalfUp => "HALF_UP",
        RoundingMode::HalfEven => "HALF_EVEN",
        RoundingMode::Floor => "FLOOR",
        RoundingMode::Ceil => "CEIL",
        RoundingMode::WholeUnitHalfUp => "WHOLE_UNIT_HALF_UP",
    }
}

/// Builds the typed [`Art170BatchSnapshot`] and canonical JCS payload for `ru.vat.art170_5pct`.
pub fn build_art170_batch_from_close_input(
    qtr: &str,
    v: &Vat170Input,
    pack: &RuVatPackConfig,
) -> Result<(Art170BatchSnapshot, String), ProblemDetails> {
    let direct_taxable = v
        .total_aggregate_cost_minor
        .checked_sub(v.direct_exempt_cost_minor)
        .and_then(|x| x.checked_sub(v.allocated_ohr_exempt_minor))
        .ok_or_else(|| bad("negative direct taxable expense base"))?;
    if direct_taxable < 0 {
        return Err(bad("exempt costs exceed total aggregate costs"));
    }
    let coa = Art170CoaProfile {
        vat_payable: pack.coa_code("vat_payable")?.to_owned(),
        vat_input_overhead: pack.coa_code("vat_input_overhead")?.to_owned(),
        vat_input_os: pack.coa_code("vat_input_os")?.to_owned(),
        vat_input_nma: Some(pack.coa_code("vat_input_nma")?.to_owned()),
        cost_adjustment_default: pack.coa_code("cost_adjustment_default")?.to_owned(),
    };
    let mut items = Vec::new();
    if v.taxable_only_vat_minor > 0 {
        items.push(Account19Item {
            entry_id: "close_direct_taxable".to_owned(),
            pool: Account19Pool::DirectTaxable,
            month_in_quarter: 3,
            is_os_nma: false,
            is_nma: false,
            vat_minor: v.taxable_only_vat_minor,
            input_vat_account: Some(coa.vat_input_overhead.clone()),
            target_cost_account: coa.cost_adjustment_default.clone(),
        });
    }
    if v.exempt_only_vat_minor > 0 {
        items.push(Account19Item {
            entry_id: "close_direct_exempt".to_owned(),
            pool: Account19Pool::DirectExempt,
            month_in_quarter: 3,
            is_os_nma: false,
            is_nma: false,
            vat_minor: v.exempt_only_vat_minor,
            input_vat_account: Some(coa.vat_input_overhead.clone()),
            target_cost_account: coa.cost_adjustment_default.clone(),
        });
    }
    if v.mixed_pool_vat_minor > 0 {
        items.push(Account19Item {
            entry_id: "close_shared_overhead".to_owned(),
            pool: Account19Pool::SharedOverhead,
            month_in_quarter: 3,
            is_os_nma: false,
            is_nma: false,
            vat_minor: v.mixed_pool_vat_minor,
            input_vat_account: Some(coa.vat_input_overhead.clone()),
            target_cost_account: coa.cost_adjustment_default.clone(),
        });
    }
    let allow_zero_exp = v
        .zero_cost_policy_basis
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let allow_zero_rev = v
        .zero_revenue_policy_basis
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let snap = Art170BatchSnapshot {
        period: qtr.to_owned(),
        deduction_mode: "PROPORTIONAL_CREDIT".to_owned(),
        barrier_ppm: pack.art170.barrier_ppm,
        ppm_scale: pack.art170.ppm_scale,
        share_nano_scale: pack.art170.share_nano_scale,
        rounding_mode: rounding_wire(pack.art170.rounding_mode).to_owned(),
        coa_profile: coa,
        policy: Art170Policy {
            apply_5pct_rule: true,
            overhead_expense_split_by_shipment: false,
            os_monthly_proportion: true,
            allow_zero_expense_base: allow_zero_exp,
            allow_zero_revenue_base: allow_zero_rev,
        },
        quarterly_expenses_ex_vat: QuarterlyExpensesExVat {
            direct_taxable_minor: direct_taxable,
            direct_exempt_minor: v
                .direct_exempt_cost_minor
                .checked_add(v.allocated_ohr_exempt_minor)
                .ok_or_else(|| bad("exempt expense overflow"))?,
            general_overhead_minor: 0,
        },
        quarterly_shipments_ex_vat: QuarterlyShipmentsExVat {
            taxable_rf_and_art148_minor: v.taxable_revenue_minor,
            exempt_art149_minor: v.exempt_revenue_minor,
            monthly_breakdown: Vec::new(),
        },
        account19_items: items,
    };
    let wire_items: Vec<Value> = snap
        .account19_items
        .iter()
        .map(|it| {
            let pool = match it.pool {
                Account19Pool::DirectTaxable => "DIRECT_TAXABLE",
                Account19Pool::DirectExempt => "DIRECT_EXEMPT",
                Account19Pool::SharedOverhead => "SHARED_OVERHEAD",
            };
            json!({
                "entry_id": it.entry_id,
                "pool": pool,
                "month_in_quarter": it.month_in_quarter,
                "is_os_nma": it.is_os_nma,
                "is_nma": it.is_nma,
                "vat_minor": it.vat_minor.to_string(),
                "input_vat_account": it.input_vat_account,
                "target_cost_account": it.target_cost_account,
            })
        })
        .collect();
    let jcs = canonicalize_jcs_string(&json!({
        "period": snap.period,
        "deduction_mode": snap.deduction_mode,
        "barrier_ppm": snap.barrier_ppm,
        "ppm_scale": snap.ppm_scale,
        "share_nano_scale": snap.share_nano_scale,
        "rounding_mode": snap.rounding_mode,
        "coa_profile": {
            "vat_payable": snap.coa_profile.vat_payable,
            "vat_input_overhead": snap.coa_profile.vat_input_overhead,
            "vat_input_os": snap.coa_profile.vat_input_os,
            "vat_input_nma": snap.coa_profile.vat_input_nma,
            "cost_adjustment_default": snap.coa_profile.cost_adjustment_default,
        },
        "policy": {
            "apply_5pct_rule": snap.policy.apply_5pct_rule,
            "overhead_expense_split_by_shipment": snap.policy.overhead_expense_split_by_shipment,
            "os_monthly_proportion": snap.policy.os_monthly_proportion,
            "allow_zero_expense_base": snap.policy.allow_zero_expense_base,
            "allow_zero_revenue_base": snap.policy.allow_zero_revenue_base,
        },
        "quarterly_expenses_ex_vat": {
            "direct_taxable_minor": snap.quarterly_expenses_ex_vat.direct_taxable_minor.to_string(),
            "direct_exempt_minor": snap.quarterly_expenses_ex_vat.direct_exempt_minor.to_string(),
            "general_overhead_minor": snap.quarterly_expenses_ex_vat.general_overhead_minor.to_string(),
        },
        "quarterly_shipments_ex_vat": {
            "taxable_rf_and_art148_minor": snap.quarterly_shipments_ex_vat.taxable_rf_and_art148_minor.to_string(),
            "exempt_art149_minor": snap.quarterly_shipments_ex_vat.exempt_art149_minor.to_string(),
            "monthly_breakdown": [],
        },
        "account19_items": wire_items,
    }))
    .map_err(bad)?;
    Ok((snap, jcs))
}

fn parse_minor_field(obj: &Value, key: &str) -> Result<i64, ProblemDetails> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| bad(format!("missing string field `{key}`")))?
        .parse::<i64>()
        .map_err(bad)
}

/// Decodes the WASM `ru.vat.art170_5pct` delta metadata into [`Vat170Plan`] + [`Art170Outcome`].
pub fn decode_wasm_art170_plan(
    pack: &RuVatPackConfig,
    snap: &Art170BatchSnapshot,
    metadata_json: &str,
    cur: CurrencyCode,
    allocated_ohr_exempt_minor: i64,
    direct_exempt_cost_minor: i64,
) -> Result<(Vat170Plan, Art170Outcome), ProblemDetails> {
    let m: Value = serde_json::from_str(metadata_json).map_err(bad)?;
    let raw_splits = m
        .get("item_splits")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("missing item_splits in WASM Art.170 metadata"))?;
    let mut item_splits = Vec::with_capacity(raw_splits.len());
    for rs in raw_splits {
        item_splits.push(Art170ItemSplit {
            entry_id: rs["entry_id"]
                .as_str()
                .ok_or_else(|| bad("entry_id"))?
                .to_owned(),
            deductible_minor: parse_minor_field(rs, "deductible_minor")?,
            to_cost_minor: parse_minor_field(rs, "to_cost_minor")?,
            input_vat_account: rs["input_vat_account"]
                .as_str()
                .ok_or_else(|| bad("input_vat_account"))?
                .to_owned(),
            target_cost_account: rs["target_cost_account"]
                .as_str()
                .ok_or_else(|| bad("target_cost_account"))?
                .to_owned(),
        });
    }
    let out = Art170Outcome {
        ratio_exempt_ppm: m["ratio_exempt_ppm"].as_i64().ok_or_else(|| bad("ppm"))?,
        allocated_ohr_exempt_minor,
        is_within_5pct_barrier: m["is_within_5pct_barrier"]
            .as_bool()
            .ok_or_else(|| bad("barrier"))?,
        deductible_share_nano: m["deductible_share_nano"]
            .as_i64()
            .ok_or_else(|| bad("share_nano"))?,
        pool_19_total_minor: parse_minor_field(&m, "pool_19_total_minor")?,
        shared_pool_minor: parse_minor_field(&m, "shared_pool_minor")?,
        shared_deducted_minor: parse_minor_field(&m, "shared_deducted_minor")?,
        shared_to_cost_minor: parse_minor_field(&m, "shared_to_cost_minor")?,
        vat_deducted_minor: parse_minor_field(&m, "vat_deducted_minor")?,
        vat_to_cost_minor: parse_minor_field(&m, "vat_to_cost_minor")?,
        item_splits,
    };
    let svc = VatBooks1137Service::new(pack.clone());
    let mut plan = svc.build_stage_6v_plan(snap, &out, cur)?;
    plan.snapshot.direct_exempt_cost_minor = direct_exempt_cost_minor;
    plan.snapshot.allocated_ohr_exempt_minor = allocated_ohr_exempt_minor;
    Ok((plan, out))
}

/// Inputs for building a WORM [`RuVatSeparatePropRow`] linked to Stage 6V artifacts.
pub struct SeparatePropParams<'a> {
    /// Organization ID.
    pub org_id: &'a OrgId,
    /// Quarterly VAT period (`YYYY-Qn`).
    pub vat_period: &'a str,
    /// Total aggregate cost in minor units.
    pub exp_total_minor: i64,
    /// Total exempt cost in minor units.
    pub exp_exempt_minor: i64,
    /// Evaluated Art. 170 WASM outcome.
    pub outcome: &'a Art170Outcome,
    /// Functional currency.
    pub cur: CurrencyCode,
    /// Persisted `tax_vat_170_proportion_snap.id`.
    pub stage_6v_snap_id: Option<PrefixedUlid>,
    /// Emitted adjustment `fin_journal_entry.id`.
    pub adjustment_entry_id: Option<JournalEntryId>,
    /// Commit timestamp in epoch milliseconds.
    pub now_ms: i64,
}

/// Builds the WORM [`RuVatSeparatePropRow`] linked to Stage 6V snapshot & adjustment journal entry.
pub fn build_separate_prop_row(
    p: SeparatePropParams<'_>,
) -> Result<RuVatSeparatePropRow, ProblemDetails> {
    let mk = |minor| Money::new(minor, p.cur).map_err(bad);
    Ok(RuVatSeparatePropRow {
        id: TaxId::generate(),
        org_id: p.org_id.clone(),
        vat_period: p.vat_period.to_owned(),
        stage_6v_snap_id: p.stage_6v_snap_id,
        exp_total: mk(p.exp_total_minor)?,
        exp_exempt: mk(p.exp_exempt_minor)?,
        ratio_exempt_ppm: p.outcome.ratio_exempt_ppm,
        is_within_5pct_barrier: p.outcome.is_within_5pct_barrier,
        deductible_share_nano: p.outcome.deductible_share_nano,
        pool_19_total: mk(p.outcome.pool_19_total_minor)?,
        vat_deducted: mk(p.outcome.vat_deducted_minor)?,
        vat_to_cost: mk(p.outcome.vat_to_cost_minor)?,
        adjustment_entry_id: p.adjustment_entry_id,
        created_at_ms: p.now_ms,
    })
}
