//! Pure Art. 170 p. 4 / 4.1 separate-VAT proportion engine (0 floats, 0 hardcoded thresholds).

#![forbid(unsafe_code)]

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{JVal, to_jcs_string};
use crate::math::{
    PackErr, RoundingMode, allocate_keyed_i64, checked_gl_i64, div_rounded_i128,
    parse_rounding_mode,
};
use crate::vat::DeltaOut;

pub use crate::vat::separate_5pct_types::{
    Account19Item, Account19Pool, Art170BatchSnapshot, Art170CoaProfile, Art170ItemSplit,
    Art170Outcome, Art170Policy, MonthlyShipment, QuarterlyExpensesExVat, QuarterlyShipmentsExVat,
    parse_snapshot,
};

fn missing_base(detail: &str) -> PackErr {
    PackErr::new(
        "aifina.ledger.vat170_missing_base",
        detail,
        "Provide non-zero expense/revenue base or configure a pinned zero-base policy",
    )
}

fn add64(a: i64, b: i64) -> Result<i64, PackErr> {
    a.checked_add(b)
        .ok_or_else(|| PackErr::invalid("art170 sum overflow"))
}

/// Evaluates Art. 170 p. 4 & 4.1 separate-VAT proportion deterministically in `i128`.
pub fn evaluate_art170_5pct(snap: &Art170BatchSnapshot) -> Result<Art170Outcome, PackErr> {
    let rm = parse_rounding_mode(&snap.rounding_mode)?;
    if snap.ppm_scale <= 0
        || snap.share_nano_scale <= 0
        || snap.barrier_ppm < 0
        || snap.barrier_ppm > snap.ppm_scale
        || snap.account19_items.iter().any(|i| i.vat_minor < 0)
    {
        return Err(PackErr::invalid("invalid scale, barrier, or negative VAT"));
    }
    if snap.deduction_mode == "NO_CREDIT" {
        return eval_no_credit(snap);
    }
    if snap.deduction_mode != "PROPORTIONAL_CREDIT" && snap.deduction_mode != "FULL_CREDIT" {
        return Err(PackErr::invalid("unsupported deduction_mode"));
    }
    let (exp, shp) = (
        &snap.quarterly_expenses_ex_vat,
        &snap.quarterly_shipments_ex_vat,
    );
    if [
        exp.direct_taxable_minor,
        exp.direct_exempt_minor,
        exp.general_overhead_minor,
        shp.taxable_rf_and_art148_minor,
        shp.exempt_art149_minor,
    ]
    .iter()
    .any(|&v| v < 0)
    {
        return Err(PackErr::invalid("expense and shipment bases must be >= 0"));
    }
    let (d_tax, d_exm, ovh) = (
        i128::from(exp.direct_taxable_minor),
        i128::from(exp.direct_exempt_minor),
        i128::from(exp.general_overhead_minor),
    );
    let total_exp = d_tax + d_exm + ovh;
    let (q_tax, q_exm) = (
        i128::from(shp.taxable_rf_and_art148_minor),
        i128::from(shp.exempt_art149_minor),
    );
    let q_tot = q_tax + q_exm;
    let has_shared = snap
        .account19_items
        .iter()
        .any(|i| i.pool == Account19Pool::SharedOverhead && i.vat_minor > 0);
    if snap.deduction_mode == "PROPORTIONAL_CREDIT"
        && has_shared
        && total_exp == 0
        && !snap.policy.allow_zero_expense_base
    {
        return Err(missing_base(
            "missing total expense base for shared VAT pool",
        ));
    }

    let shared_exm = if ovh == 0 {
        0
    } else if snap.policy.overhead_expense_split_by_shipment && q_tot > 0 {
        div_rounded_i128(
            ovh.checked_mul(q_exm)
                .ok_or_else(|| PackErr::invalid("ovf"))?,
            q_tot,
            rm,
        )?
    } else if !snap.policy.overhead_expense_split_by_shipment && d_tax + d_exm > 0 {
        div_rounded_i128(
            ovh.checked_mul(d_exm)
                .ok_or_else(|| PackErr::invalid("ovf"))?,
            d_tax + d_exm,
            rm,
        )?
    } else {
        0
    };
    let tot_exm = d_exm + shared_exm;
    let ratio_exempt_ppm = if total_exp == 0 {
        0
    } else {
        let num = tot_exm
            .checked_mul(i128::from(snap.ppm_scale))
            .ok_or_else(|| PackErr::invalid("ppm overflow"))?;
        checked_gl_i64(div_rounded_i128(num, total_exp, rm)?, "ratio_exempt_ppm")?
    };
    let exact_within = total_exp > 0
        && tot_exm
            .checked_mul(i128::from(snap.ppm_scale))
            .ok_or_else(|| PackErr::invalid("barrier lhs overflow"))?
            <= total_exp
                .checked_mul(i128::from(snap.barrier_ppm))
                .ok_or_else(|| PackErr::invalid("barrier rhs overflow"))?;
    let is_within =
        snap.deduction_mode == "FULL_CREDIT" || (snap.policy.apply_5pct_rule && exact_within);

    let deductible_share_nano = if is_within {
        snap.share_nano_scale
    } else if q_tot == 0 {
        if has_shared && !snap.policy.allow_zero_revenue_base {
            return Err(missing_base("missing shipment revenue base for shared VAT"));
        }
        0
    } else {
        let num = q_tax
            .checked_mul(i128::from(snap.share_nano_scale))
            .ok_or_else(|| PackErr::invalid("share_nano overflow"))?;
        checked_gl_i64(div_rounded_i128(num, q_tot, rm)?, "deductible_share_nano")?
    };

    allocate_all_buckets(
        snap,
        rm,
        is_within,
        (q_tax, q_tot),
        ratio_exempt_ppm,
        deductible_share_nano,
    )
}

fn eval_no_credit(snap: &Art170BatchSnapshot) -> Result<Art170Outcome, PackErr> {
    let (mut total_to_cost, mut shared_pool) = (0_i64, 0_i64);
    let mut splits = Vec::with_capacity(snap.account19_items.len());
    for item in &snap.account19_items {
        total_to_cost = add64(total_to_cost, item.vat_minor)?;
        if item.pool == Account19Pool::SharedOverhead {
            shared_pool = add64(shared_pool, item.vat_minor)?;
        }
        splits.push(Art170ItemSplit {
            entry_id: item.entry_id.clone(),
            deductible_minor: 0,
            to_cost_minor: item.vat_minor,
            target_cost_account: item.target_cost_account.clone(),
        });
    }
    Ok(Art170Outcome {
        ratio_exempt_ppm: snap.ppm_scale,
        is_within_5pct_barrier: false,
        deductible_share_nano: 0,
        pool_19_total_minor: total_to_cost,
        shared_pool_minor: shared_pool,
        shared_deducted_minor: 0,
        shared_to_cost_minor: shared_pool,
        vat_deducted_minor: 0,
        vat_to_cost_minor: total_to_cost,
        item_splits: splits,
    })
}

fn allocate_bucket(
    indices: &[usize],
    items: &[Account19Item],
    rev: (i128, i128),
    allow_zero_rev: bool,
    rm: RoundingMode,
) -> Result<BTreeMap<usize, i64>, PackErr> {
    let mut out = BTreeMap::new();
    if indices.is_empty() {
        return Ok(out);
    }
    let mut pool_sum: i128 = 0;
    let mut weights: Vec<(&str, i128)> = Vec::with_capacity(indices.len());
    for &idx in indices {
        let v = i128::from(items[idx].vat_minor);
        pool_sum = pool_sum
            .checked_add(v)
            .ok_or_else(|| PackErr::invalid("ovf"))?;
        weights.push((items[idx].entry_id.as_str(), v));
    }
    if pool_sum == 0 || rev.1 == 0 {
        if pool_sum > 0 && rev.1 == 0 && !allow_zero_rev {
            return Err(missing_base("missing revenue base for shared VAT bucket"));
        }
        for &idx in indices {
            out.insert(idx, 0);
        }
        return Ok(out);
    }
    let prod = pool_sum
        .checked_mul(rev.0)
        .ok_or_else(|| PackErr::invalid("ovf"))?;
    let total_ded = checked_gl_i64(div_rounded_i128(prod, rev.1, rm)?, "bucket_ded")?;
    for (&idx, (_, share)) in indices.iter().zip(allocate_keyed_i64(total_ded, &weights)?) {
        out.insert(idx, share);
    }
    Ok(out)
}

fn month_rev(
    snap: &Art170BatchSnapshot,
    month: u8,
    fallback: (i128, i128),
) -> Result<(i128, i128), PackErr> {
    if let Some(m) = snap
        .quarterly_shipments_ex_vat
        .monthly_breakdown
        .iter()
        .find(|x| x.month == month)
    {
        if m.taxable_minor < 0 || m.exempt_minor < 0 {
            return Err(PackErr::invalid("monthly shipment amounts must be >= 0"));
        }
        let mt = i128::from(m.taxable_minor);
        return Ok((mt, mt + i128::from(m.exempt_minor)));
    }
    Ok(fallback)
}

fn allocate_all_buckets(
    snap: &Art170BatchSnapshot,
    rm: RoundingMode,
    is_within: bool,
    q_rev: (i128, i128),
    ratio_exempt_ppm: i64,
    deductible_share_nano: i64,
) -> Result<Art170Outcome, PackErr> {
    let (mut b_m1, mut b_m2, mut b_q) = (Vec::new(), Vec::new(), Vec::new());
    if !is_within {
        for (idx, item) in snap.account19_items.iter().enumerate() {
            if item.pool != Account19Pool::SharedOverhead || item.vat_minor == 0 {
                continue;
            }
            let monthly = item.is_os_nma && snap.policy.os_monthly_proportion;
            match (monthly, item.month_in_quarter) {
                (true, 1) => b_m1.push(idx),
                (true, 2) => b_m2.push(idx),
                _ => b_q.push(idx),
            }
        }
    }
    let allow = snap.policy.allow_zero_revenue_base;
    let mut ded_map = allocate_bucket(&b_q, &snap.account19_items, q_rev, allow, rm)?;
    ded_map.extend(allocate_bucket(
        &b_m1,
        &snap.account19_items,
        month_rev(snap, 1, q_rev)?,
        allow,
        rm,
    )?);
    ded_map.extend(allocate_bucket(
        &b_m2,
        &snap.account19_items,
        month_rev(snap, 2, q_rev)?,
        allow,
        rm,
    )?);

    let (mut tot_ded, mut tot_cost, mut sh_pool, mut sh_ded, mut sh_cost) = (0, 0, 0, 0, 0);
    let mut splits = Vec::with_capacity(snap.account19_items.len());
    for (idx, item) in snap.account19_items.iter().enumerate() {
        let vat = item.vat_minor;
        let (ded, cost) = match item.pool {
            Account19Pool::DirectTaxable => (vat, 0),
            Account19Pool::DirectExempt => (0, vat),
            Account19Pool::SharedOverhead => {
                sh_pool = add64(sh_pool, vat)?;
                let d = if is_within {
                    vat
                } else {
                    ded_map.get(&idx).copied().unwrap_or(0)
                };
                sh_ded = add64(sh_ded, d)?;
                sh_cost = add64(sh_cost, vat - d)?;
                (d, vat - d)
            }
        };
        tot_ded = add64(tot_ded, ded)?;
        tot_cost = add64(tot_cost, cost)?;
        splits.push(Art170ItemSplit {
            entry_id: item.entry_id.clone(),
            deductible_minor: ded,
            to_cost_minor: cost,
            target_cost_account: item.target_cost_account.clone(),
        });
    }
    Ok(Art170Outcome {
        ratio_exempt_ppm,
        is_within_5pct_barrier: is_within,
        deductible_share_nano,
        pool_19_total_minor: add64(tot_ded, tot_cost)?,
        shared_pool_minor: sh_pool,
        shared_deducted_minor: sh_ded,
        shared_to_cost_minor: sh_cost,
        vat_deducted_minor: tot_ded,
        vat_to_cost_minor: tot_cost,
        item_splits: splits,
    })
}

/// Runs `ru.vat.art170_5pct` on a prefetched JCS snapshot and emits canonical [`DeltaOut`] rows.
pub fn run_procedure(batch_jcs: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let snap = parse_snapshot(batch_jcs)?;
    let out = evaluate_art170_5pct(&snap)?;
    let meta = build_metadata_jcs(&snap, &out);
    let mut deltas = Vec::new();
    if out.vat_deducted_minor > 0 {
        deltas.push(DeltaOut {
            entry_kind: "TAX_INPUT".to_string(),
            sign: 1,
            base_minor: out.pool_19_total_minor,
            tax_minor: out.vat_deducted_minor,
            gl_account_code: Some(snap.coa_profile.vat_payable.clone()),
            tags: vec![("RU:VAT:S3:L120:TAX".to_string(), 1)],
            metadata_json: meta.clone(),
        });
    }
    deltas.push(DeltaOut {
        entry_kind: "cost_adjustment".to_string(),
        sign: 1,
        base_minor: out.pool_19_total_minor,
        tax_minor: out.vat_to_cost_minor,
        gl_account_code: Some(snap.coa_profile.cost_adjustment_default.clone()),
        tags: vec![("RU:VAT:ART170:TO_COST".to_string(), 1)],
        metadata_json: meta,
    });
    Ok(deltas)
}

fn build_metadata_jcs(snap: &Art170BatchSnapshot, out: &Art170Outcome) -> String {
    let kv = |k: &str, v: JVal| (k.to_string(), v);
    let ms = |n: i64| JVal::Str(n.to_string());
    let splits_arr = out
        .item_splits
        .iter()
        .map(|s| {
            JVal::Object(BTreeMap::from([
                kv("entry_id", JVal::Str(s.entry_id.clone())),
                kv("deductible_minor", ms(s.deductible_minor)),
                kv("to_cost_minor", ms(s.to_cost_minor)),
                kv(
                    "target_cost_account",
                    JVal::Str(s.target_cost_account.clone()),
                ),
            ]))
        })
        .collect();
    to_jcs_string(&JVal::Object(BTreeMap::from([
        kv("period", JVal::Str(snap.period.clone())),
        kv("ratio_exempt_ppm", JVal::Int(out.ratio_exempt_ppm)),
        kv(
            "is_within_5pct_barrier",
            JVal::Bool(out.is_within_5pct_barrier),
        ),
        kv(
            "deductible_share_nano",
            JVal::Int(out.deductible_share_nano),
        ),
        kv("pool_19_total_minor", ms(out.pool_19_total_minor)),
        kv("shared_pool_minor", ms(out.shared_pool_minor)),
        kv("shared_deducted_minor", ms(out.shared_deducted_minor)),
        kv("shared_to_cost_minor", ms(out.shared_to_cost_minor)),
        kv("vat_deducted_minor", ms(out.vat_deducted_minor)),
        kv("vat_to_cost_minor", ms(out.vat_to_cost_minor)),
        kv("nu_synced", JVal::Bool(true)),
        kv("item_splits", JVal::Array(splits_arr)),
    ])))
}
