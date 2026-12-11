//! Pure `#![no_std]` Stage 6V Art. 170 outcome validation & item-split grouping planner.

#![forbid(unsafe_code)]

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::json::{JObj, JVal, as_obj, jcs_obj, req_arr, req_minor_str, req_obj, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::PackErr;
use crate::vat::codec::wire_money;

fn add_grp(
    g: &mut BTreeMap<(String, String), i64>,
    dr: &str,
    cr: &str,
    a: i64,
    s: i64,
) -> Result<i64, PackErr> {
    let k = (dr.into(), cr.into());
    let cur = g.get(&k).copied().unwrap_or(0);
    g.insert(
        k,
        cur.checked_add(a)
            .ok_or_else(|| PackErr::invalid("Art. 170 group overflow"))?,
    );
    s.checked_add(a)
        .ok_or_else(|| PackErr::invalid("Art. 170 sum overflow"))
}

/// Evaluates `ru.vat.stage_6v_plan` under `aifina:localization@2.0.0`.
pub fn evaluate_stage_6v_plan(
    req: &BatchEvalRequest,
    policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let coa = req_obj(policy, "coa_profile")?;
    let vp = req_str(coa, "vat_payable")?;
    let ccy = req_str(facts, "currency")?;
    let period = req_str(facts, "period")?;
    let expected_ded = req_minor_str(req_obj(facts, "vat_deducted")?, "minor")?;
    let expected_cost = req_minor_str(req_obj(facts, "vat_to_cost")?, "minor")?;

    let mut signed = BTreeSet::new();
    let mut inputs = BTreeSet::new();
    for (k, v) in coa {
        if let JVal::Str(code) = v {
            signed.insert(code.as_str());
            if k.starts_with("vat_input_") {
                inputs.insert(code.as_str());
            }
        }
    }

    let splits = req_arr(facts, "item_splits")?;
    let (mut ded_g, mut cost_g) = (BTreeMap::new(), BTreeMap::new());
    let (mut s_ded, mut s_cost) = (0_i64, 0_i64);

    for sp_val in splits {
        let sp = as_obj(sp_val, "item_split")?;
        let input_acc = req_str(sp, "input_vat_account")?;
        let target_acc = req_str(sp, "target_cost_account")?;
        let ded = req_minor_str(req_obj(sp, "deductible")?, "minor")?;
        let cost = req_minor_str(req_obj(sp, "to_cost")?, "minor")?;
        if ded < 0 || cost < 0 {
            return Err(PackErr::invalid("negative Art. 170 split"));
        }
        if !inputs.contains(input_acc) || !signed.contains(target_acc) {
            return Err(PackErr::new(
                "aifina.ledger.account_role_mismatch",
                "Art. 170 split account not in signed profile",
                "Use accounts declared in policy.coa_profile",
            ));
        }
        if ded > 0 {
            s_ded = add_grp(&mut ded_g, vp, input_acc, ded, s_ded)?;
        }
        if cost > 0 {
            s_cost = add_grp(&mut cost_g, target_acc, input_acc, cost, s_cost)?;
        }
    }

    if s_ded != expected_ded || s_cost != expected_cost {
        return Err(PackErr::invalid("Art. 170 item_splits mismatch totals"));
    }

    let mut items = Vec::with_capacity(ded_g.len() + cost_g.len());
    for (groups, nu_sync, lbl) in [(ded_g, false, "credit"), (cost_g, true, "to cost")] {
        for ((dr, cr), amt) in groups {
            let nu = if nu_sync { amt } else { 0 };
            let res_jcs = jcs_obj(&[
                ("amount", wire_money(amt, ccy)),
                ("credit_account", JVal::Str(cr.clone())),
                ("debit_account", JVal::Str(dr.clone())),
                (
                    "memo",
                    JVal::Str(format!("Stage 6V Art.170 VAT {lbl} ({period})")),
                ),
                ("nu_amount", wire_money(nu, ccy)),
                ("period", JVal::Str(period.into())),
            ]);
            items.push(trace_item(
                &req.operation_code,
                &req.effective_date,
                format!("{lbl}:{dr}:{cr}"),
                res_jcs,
            ));
        }
    }

    let summary = jcs_obj(&[
        ("entry_count", JVal::Str(items.len().to_string())),
        ("vat_deducted", wire_money(s_ded, ccy)),
        ("vat_to_cost", wire_money(s_cost, ccy)),
    ]);
    Ok((items, summary))
}
