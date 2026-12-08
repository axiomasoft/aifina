//! Shared Stage 6V Art. 170 WASM batch builder, Section 3 ruble rounding, and `ru_vat_separate_prop` bridge.

#![forbid(unsafe_code)]

use aifina_core::{
    CurrencyCode, JournalEntryId, Money, OrgId, PrefixedUlid, ProblemDetails, RoundingMode, TaxId,
    canonicalize_jcs_string,
};
use aifina_ledger::domain::month_close::inputs::{Vat170Input, Vat170PoolKind};
use aifina_ledger::domain::month_close::stages_tax::Vat170Plan;
use aifina_ledger::domain::month_close::{CloseStage, PlannedCloseEntry};
use aifina_ledger::domain::periods::statutory_policy::PinnedMonthClosePolicy;
pub use aifina_pack_ru_wasm::vat::separate_5pct_types::Art170Outcome;
use aifina_pack_ru_wasm::vat::separate_5pct_types::{
    Account19Item, Account19Pool, Art170BatchSnapshot, Art170CoaProfile, Art170ItemSplit,
    Art170Policy, MonthlyShipment, QuarterlyExpensesExVat, QuarterlyShipmentsExVat,
};
use serde_json::{Value, json};

use crate::ports::{RuVatPackConfig, RuVatSeparatePropRow};
use crate::vat::codec::{err_pd, map_db_error as db_err};
use crate::vat::vat_books_1137_service::VatBooks1137Service;

fn bad(detail: impl ToString) -> ProblemDetails {
    err_pd(422, "aifina.ledger.vat170_wasm_bridge", detail)
}

/// Maps WASM Art. 170 errors into canonical RFC 9457 ProblemDetails.
#[must_use]
pub fn map_wasm_art170_err(e: impl ToString) -> ProblemDetails {
    let d = e.to_string();
    let code = if d.contains("vat170_missing_base") {
        "aifina.ledger.vat170_missing_base"
    } else {
        "aifina.ledger.vat170_wasm_failed"
    };
    err_pd(422, code, d)
}

/// Transaction-local Stage 6V Art. 170 outcome queued for atomic `ru_vat_separate_prop` write.
pub struct PendingSeparateProp {
    /// Quarterly VAT period (`YYYY-Qn`).
    pub vat_period: String,
    /// Total aggregate cost in minor units.
    pub exp_total_minor: i64,
    /// Total exempt cost in minor units.
    pub exp_exempt_minor: i64,
    /// Functional currency.
    pub cur: CurrencyCode,
    /// Evaluated WASM Art. 170 outcome.
    pub outcome: Art170Outcome,
}

/// Decoded active RU VAT pack artifacts ready for `TaxPackHost` Stage 6V execution.
pub struct PreparedStage6vWasm {
    /// Verified WASM component SHA-256 digest from the signed manifest.
    pub digest: String,
    /// Active RU VAT pack configuration.
    pub pack: RuVatPackConfig,
    /// Typed Art. 170 batch snapshot.
    pub snap: Art170BatchSnapshot,
    /// Canonical JCS payload for `ru.vat.art170_5pct`.
    pub batch_jcs: String,
}

pub(super) fn installed_stage_6v_pack(
    pack_data_jcs: &str,
    manifest_jcs: &str,
) -> Result<Option<(String, RuVatPackConfig)>, ProblemDetails> {
    let manifest: aifina_tax::domain::pack::Manifest =
        serde_json::from_str(manifest_jcs).map_err(db_err)?;
    let Some(digest) = manifest.wasm_module_sha256 else {
        return Ok(None);
    };
    let pack = RuVatPackConfig::from_installed_pack_data(pack_data_jcs, manifest_jcs)?;
    Ok(Some((digest, pack)))
}

/// Parses installed pack manifest/data and prepares the Stage 6V WASM batch snapshot.
pub fn prepare_stage_6v_wasm(
    pack_data_jcs: &str,
    manifest_jcs: &str,
    qtr: &str,
    input: &Vat170Input,
    pol: &PinnedMonthClosePolicy,
) -> Result<Option<PreparedStage6vWasm>, ProblemDetails> {
    let Some((digest, pack)) = installed_stage_6v_pack(pack_data_jcs, manifest_jcs)? else {
        return Ok(None);
    };
    let (snap, batch_jcs) = build_art170_batch_from_close_input(qtr, input, pol, &pack)?;
    Ok(Some(PreparedStage6vWasm {
        digest,
        pack,
        snap,
        batch_jcs,
    }))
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

fn pool_wire(p: Account19Pool) -> &'static str {
    match p {
        Account19Pool::DirectTaxable => "DIRECT_TAXABLE",
        Account19Pool::DirectExempt => "DIRECT_EXEMPT",
        Account19Pool::SharedOverhead => "SHARED_OVERHEAD",
    }
}

fn snap_to_jcs(s: &Art170BatchSnapshot) -> Result<String, ProblemDetails> {
    let items: Vec<Value> = s.account19_items.iter().map(|it| json!({
        "entry_id": it.entry_id, "pool": pool_wire(it.pool), "month_in_quarter": it.month_in_quarter,
        "is_os_nma": it.is_os_nma, "is_nma": it.is_nma, "vat_minor": it.vat_minor.to_string(),
        "input_vat_account": it.input_vat_account, "target_cost_account": it.target_cost_account,
    })).collect();
    let months: Vec<Value> = s.quarterly_shipments_ex_vat.monthly_breakdown.iter().map(|m| json!({
        "month": m.month, "taxable_minor": m.taxable_minor.to_string(), "exempt_minor": m.exempt_minor.to_string(),
    })).collect();
    let (e, sh, c, p) = (
        &s.quarterly_expenses_ex_vat,
        &s.quarterly_shipments_ex_vat,
        &s.coa_profile,
        &s.policy,
    );
    canonicalize_jcs_string(&json!({
        "period": s.period, "deduction_mode": s.deduction_mode, "barrier_ppm": s.barrier_ppm,
        "ppm_scale": s.ppm_scale, "share_nano_scale": s.share_nano_scale, "rounding_mode": s.rounding_mode,
        "coa_profile": {
            "vat_payable": c.vat_payable, "vat_input_overhead": c.vat_input_overhead,
            "vat_input_os": c.vat_input_os, "vat_input_nma": c.vat_input_nma,
            "cost_adjustment_default": c.cost_adjustment_default,
        },
        "policy": {
            "apply_5pct_rule": p.apply_5pct_rule,
            "overhead_expense_split_by_shipment": p.overhead_expense_split_by_shipment,
            "os_monthly_proportion": p.os_monthly_proportion,
            "allow_zero_expense_base": p.allow_zero_expense_base,
            "allow_zero_revenue_base": p.allow_zero_revenue_base,
        },
        "quarterly_expenses_ex_vat": {
            "direct_taxable_minor": e.direct_taxable_minor.to_string(),
            "direct_exempt_minor": e.direct_exempt_minor.to_string(),
            "general_overhead_minor": e.general_overhead_minor.to_string(),
        },
        "quarterly_shipments_ex_vat": {
            "taxable_rf_and_art148_minor": sh.taxable_rf_and_art148_minor.to_string(),
            "exempt_art149_minor": sh.exempt_art149_minor.to_string(),
            "monthly_breakdown": months,
        },
        "account19_items": items,
    })).map_err(bad)
}

/// Builds the typed [`Art170BatchSnapshot`] and canonical JCS payload from persisted object rows,
/// monthly revenue breakdown, pinned close elections, and signed `.atcp` profile.
pub fn build_art170_batch_from_close_input(
    qtr: &str,
    v: &Vat170Input,
    pol: &PinnedMonthClosePolicy,
    pack: &RuVatPackConfig,
) -> Result<(Art170BatchSnapshot, String), ProblemDetails> {
    let direct_exempt = v
        .direct_exempt_cost_minor
        .checked_add(v.allocated_ohr_exempt_minor)
        .ok_or_else(|| bad("exempt ovf"))?;
    let direct_taxable = v
        .total_aggregate_cost_minor
        .checked_sub(direct_exempt)
        .filter(|&x| x >= 0)
        .ok_or_else(|| bad("exempt > total"))?;
    let coa = Art170CoaProfile {
        vat_payable: pack.coa_code("vat_payable")?.to_owned(),
        vat_input_overhead: pack.coa_code("vat_input_overhead")?.to_owned(),
        vat_input_os: pack.coa_code("vat_input_os")?.to_owned(),
        vat_input_nma: Some(pack.coa_code("vat_input_nma")?.to_owned()),
        cost_adjustment_default: pack.coa_code("cost_adjustment_default")?.to_owned(),
    };
    let os_capex = pack.coa_code("os_capex")?.to_owned();
    let items: Vec<Account19Item> = if !v.object_items.is_empty() {
        v.object_items
            .iter()
            .map(|o| {
                let asset = o.is_os_nma || o.is_nma;
                let def_tgt = if asset {
                    &os_capex
                } else {
                    &coa.cost_adjustment_default
                };
                let pool = match o.pool {
                    Vat170PoolKind::DirectTaxable => Account19Pool::DirectTaxable,
                    Vat170PoolKind::DirectExempt => Account19Pool::DirectExempt,
                    Vat170PoolKind::SharedOverhead => Account19Pool::SharedOverhead,
                };
                Account19Item {
                    entry_id: o.entry_id.clone(),
                    pool,
                    month_in_quarter: o.month_in_quarter,
                    is_os_nma: asset,
                    is_nma: o.is_nma,
                    vat_minor: o.vat_minor,
                    input_vat_account: o.input_vat_account.clone(),
                    target_cost_account: o
                        .target_cost_account
                        .clone()
                        .unwrap_or_else(|| def_tgt.clone()),
                }
            })
            .collect()
    } else {
        [
            (
                "close_direct_taxable",
                Account19Pool::DirectTaxable,
                v.taxable_only_vat_minor,
            ),
            (
                "close_direct_exempt",
                Account19Pool::DirectExempt,
                v.exempt_only_vat_minor,
            ),
            (
                "close_shared_overhead",
                Account19Pool::SharedOverhead,
                v.mixed_pool_vat_minor,
            ),
        ]
        .into_iter()
        .filter(|&(_, _, amt)| amt > 0)
        .map(|(id, pool, vat_minor)| Account19Item {
            entry_id: id.to_owned(),
            pool,
            month_in_quarter: 3,
            is_os_nma: false,
            is_nma: false,
            vat_minor,
            input_vat_account: Some(coa.vat_input_overhead.clone()),
            target_cost_account: coa.cost_adjustment_default.clone(),
        })
        .collect()
    };
    let non_empty = |o: &Option<String>| o.as_deref().is_some_and(|s| !s.trim().is_empty());
    let monthly_breakdown = v
        .monthly_revenues
        .iter()
        .map(|m| MonthlyShipment {
            month: m.month,
            taxable_minor: m.taxable_revenue_minor,
            exempt_minor: m.exempt_revenue_minor,
        })
        .collect();
    let snap = Art170BatchSnapshot {
        period: qtr.to_owned(),
        deduction_mode: "PROPORTIONAL_CREDIT".into(),
        barrier_ppm: pack.art170.barrier_ppm,
        ppm_scale: pack.art170.ppm_scale,
        share_nano_scale: pack.art170.share_nano_scale,
        rounding_mode: rounding_wire(pack.art170.rounding_mode).into(),
        coa_profile: coa,
        policy: Art170Policy {
            apply_5pct_rule: pol.vat_5pct_rule_enabled,
            overhead_expense_split_by_shipment: false,
            os_monthly_proportion: pol.vat_os_monthly_proportion,
            allow_zero_expense_base: non_empty(&v.zero_cost_policy_basis),
            allow_zero_revenue_base: non_empty(&v.zero_revenue_policy_basis),
        },
        quarterly_expenses_ex_vat: QuarterlyExpensesExVat {
            direct_taxable_minor: direct_taxable,
            direct_exempt_minor: direct_exempt,
            general_overhead_minor: 0,
        },
        quarterly_shipments_ex_vat: QuarterlyShipmentsExVat {
            taxable_rf_and_art148_minor: v.taxable_revenue_minor,
            exempt_art149_minor: v.exempt_revenue_minor,
            monthly_breakdown,
        },
        account19_items: items,
    };
    let jcs = snap_to_jcs(&snap)?;
    Ok((snap, jcs))
}

fn s_field(obj: &Value, key: &str) -> Result<String, ProblemDetails> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| bad(format!("missing `{key}`")))
}

fn m_field(obj: &Value, key: &str) -> Result<i64, ProblemDetails> {
    s_field(obj, key)?.parse::<i64>().map_err(bad)
}

/// Decodes WASM `ru.vat.art170_5pct` metadata into [`Vat170Plan`] + [`PendingSeparateProp`],
/// appending quarterly Section 3 whole-ruble rounding (`68.02 <-> 91.01/91.02`, `NU = 0`).
pub fn finalize_stage_6v_with_rounding(
    qtr: &str,
    input: &Vat170Input,
    pack: &RuVatPackConfig,
    snap: &Art170BatchSnapshot,
    metadata_json: &str,
    cur: CurrencyCode,
    live_vp_minor: i64,
) -> Result<(Vat170Plan, PendingSeparateProp), ProblemDetails> {
    let m: Value = serde_json::from_str(metadata_json).map_err(bad)?;
    let raw = m["item_splits"]
        .as_array()
        .ok_or_else(|| bad("missing item_splits"))?;
    let mut item_splits = Vec::with_capacity(raw.len());
    for rs in raw {
        item_splits.push(Art170ItemSplit {
            entry_id: s_field(rs, "entry_id")?,
            deductible_minor: m_field(rs, "deductible_minor")?,
            to_cost_minor: m_field(rs, "to_cost_minor")?,
            input_vat_account: s_field(rs, "input_vat_account")?,
            target_cost_account: s_field(rs, "target_cost_account")?,
        });
    }
    let outcome = Art170Outcome {
        ratio_exempt_ppm: m["ratio_exempt_ppm"].as_i64().ok_or_else(|| bad("ppm"))?,
        allocated_ohr_exempt_minor: input.allocated_ohr_exempt_minor,
        is_within_5pct_barrier: m["is_within_5pct_barrier"]
            .as_bool()
            .ok_or_else(|| bad("barrier"))?,
        deductible_share_nano: m["deductible_share_nano"]
            .as_i64()
            .ok_or_else(|| bad("share"))?,
        pool_19_total_minor: m_field(&m, "pool_19_total_minor")?,
        shared_pool_minor: m_field(&m, "shared_pool_minor")?,
        shared_deducted_minor: m_field(&m, "shared_deducted_minor")?,
        shared_to_cost_minor: m_field(&m, "shared_to_cost_minor")?,
        vat_deducted_minor: m_field(&m, "vat_deducted_minor")?,
        vat_to_cost_minor: m_field(&m, "vat_to_cost_minor")?,
        item_splits,
    };
    let svc = VatBooks1137Service::new(pack.clone());
    let mut plan = svc.build_stage_6v_plan(snap, &outcome, cur)?;
    plan.snapshot.direct_exempt_cost_minor = input.direct_exempt_cost_minor;
    plan.snapshot.allocated_ohr_exempt_minor = input.allocated_ohr_exempt_minor;

    let vp = pack.coa_code("vat_payable")?;
    let mut net_vp = live_vp_minor;
    for e in &plan.entries {
        if e.credit_account_code == vp {
            net_vp = net_vp
                .checked_add(e.base_minor)
                .ok_or_else(|| bad("vat ovf"))?;
        }
        if e.debit_account_code == vp {
            net_vp = net_vp
                .checked_sub(e.base_minor)
                .ok_or_else(|| bad("vat ovf"))?;
        }
    }
    if let Some(rnd) = svc.plan_section3_ruble_rounding(Money::new(net_vp, cur).map_err(bad)?)? {
        let diff = if rnd.debit_account == vp {
            "PERM_ART251_EXEMPT"
        } else {
            "PERM_ART270_NONDED"
        };
        let desc = format!("Stage 6V Section 3 VAT ruble rounding ({qtr})");
        plan.entries.push(
            PlannedCloseEntry::new(
                CloseStage::Stage6vVatProportion,
                rnd.debit_account,
                rnd.credit_account,
                rnd.amount.minor,
                rnd.nu_amount_minor,
                cur,
                Some(qtr.to_owned()),
                desc,
            )
            .with_tax(Some("pnl_99"), Some(diff)),
        );
    }
    let exp_exempt = input
        .direct_exempt_cost_minor
        .checked_add(input.allocated_ohr_exempt_minor)
        .ok_or_else(|| bad("exp ovf"))?;
    let pend = PendingSeparateProp {
        vat_period: qtr.to_owned(),
        exp_total_minor: input.total_aggregate_cost_minor,
        exp_exempt_minor: exp_exempt,
        cur,
        outcome,
    };
    Ok((plan, pend))
}

/// Builds the WORM [`RuVatSeparatePropRow`] linked to Stage 6V snapshot & adjustment journal entry.
pub fn build_separate_prop_row(
    org_id: &OrgId,
    p: &PendingSeparateProp,
    stage_6v_snap_id: Option<PrefixedUlid>,
    adjustment_entry_id: Option<JournalEntryId>,
    now_ms: i64,
) -> Result<RuVatSeparatePropRow, ProblemDetails> {
    let mk = |minor| Money::new(minor, p.cur).map_err(bad);
    Ok(RuVatSeparatePropRow {
        id: TaxId::generate(),
        org_id: org_id.clone(),
        vat_period: p.vat_period.clone(),
        stage_6v_snap_id,
        exp_total: mk(p.exp_total_minor)?,
        exp_exempt: mk(p.exp_exempt_minor)?,
        ratio_exempt_ppm: p.outcome.ratio_exempt_ppm,
        is_within_5pct_barrier: p.outcome.is_within_5pct_barrier,
        deductible_share_nano: p.outcome.deductible_share_nano,
        pool_19_total: mk(p.outcome.pool_19_total_minor)?,
        vat_deducted: mk(p.outcome.vat_deducted_minor)?,
        vat_to_cost: mk(p.outcome.vat_to_cost_minor)?,
        adjustment_entry_id,
        created_at_ms: now_ms,
    })
}
