//! Appendix 5 to Sheet 02 (`KND 1151006` v5.13/5.14) regional profit tax branch allocator.
//!
//! Uses exact Hamilton largest-remainder allocation (`10_000_000` = `100.00000%`), breaking ties
//! in favor of the head office (`is_head = true`) and then lexicographically by KPP.

#![forbid(unsafe_code)]

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::json::{JVal, as_obj, jcs_obj, parse_json, req_arr, req_bool, req_str};
use crate::math::{PackErr, allocate_keyed_i64, parse_i64_str};
use crate::osno::{attr_i64, coa_role, make_delta, money_field, policy_obj, wire_money};
use crate::vat::DeltaOut;

struct BranchInput<'a> {
    kpp: &'a str,
    oktmo: &'a str,
    is_head: bool,
    fot: i64,
    os_res: i64,
}

const fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

/// Evaluates `RU_OSNO_BRANCH_APP5`: allocates `branch_share_scale` (`10_000_000`) and `rb_tax_total`
/// across all separate subdivisions with exact conservation (`0` drift).
pub fn run_branch_appendix5(snapshot: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let root_val = parse_json(snapshot)?;
    let batch = as_obj(&root_val, "batch")?;
    let policy = policy_obj(batch, "osno")?;
    let ccy = req_str(policy, "currency")?;
    let scale = attr_i64(policy, "branch_share_scale")?;
    if scale <= 0 {
        return Err(PackErr::invalid("branch_share_scale must be positive"));
    }

    let rb_total = money_field(batch, "rb_tax_total", ccy)?;
    let acc_pay = coa_role(batch, "profit_tax_payable")?;
    let raw_branches = req_arr(batch, "branches")?;
    if raw_branches.is_empty() {
        return Err(PackErr::invalid("branches array must not be empty"));
    }

    let mut branches = Vec::with_capacity(raw_branches.len());
    let mut seen_kpp = BTreeSet::new();
    let (mut head_count, mut total_fot, mut total_os) = (0_usize, 0_i128, 0_i128);
    for row_val in raw_branches {
        let row = as_obj(row_val, "branch")?;
        let kpp = req_str(row, "kpp")?;
        if kpp.is_empty() || !seen_kpp.insert(kpp) {
            return Err(PackErr::invalid("branch kpp must be non-empty and unique"));
        }
        let is_head = req_bool(row, "is_head")?;
        head_count += usize::from(is_head);
        let fot = parse_i64_str(req_str(row, "fot_or_headcount")?)?;
        let os_res = money_field(row, "os_residual", ccy)?;
        if fot < 0 || os_res < 0 {
            return Err(PackErr::invalid("branch fot and os_residual must be >= 0"));
        }
        total_fot += i128::from(fot);
        total_os += i128::from(os_res);
        branches.push(BranchInput {
            kpp,
            oktmo: req_str(row, "oktmo")?,
            is_head,
            fot,
            os_res,
        });
    }
    if head_count > 1 || (total_fot == 0 && total_os == 0) {
        return Err(PackErr::invalid(
            "invalid branch head count or zero weight base",
        ));
    }

    // Exact arithmetic average weights: (fot_i / total_fot + os_i / total_os) / 2.
    let (fot_mult, os_mult) = if total_fot > 0 && total_os > 0 {
        let g = gcd_u128(total_fot as u128, total_os as u128) as i128;
        (total_os / g, total_fot / g)
    } else if total_fot > 0 {
        (1, 0)
    } else {
        (0, 1)
    };
    // Prefix head office with '0:' vs '1:' so Hamilton tie-breaking prefers head office first.
    let keys: Vec<String> = branches
        .iter()
        .map(|b| format!("{}:{}", if b.is_head { '0' } else { '1' }, b.kpp))
        .collect();
    let share_weights: Vec<(&str, i128)> = branches
        .iter()
        .zip(&keys)
        .map(|(b, key)| {
            let wf = i128::from(b.fot).checked_mul(fot_mult);
            let wo = i128::from(b.os_res).checked_mul(os_mult);
            let w = wf
                .zip(wo)
                .and_then(|(a, b)| a.checked_add(b))
                .ok_or_else(|| PackErr::invalid("branch weight overflow"))?;
            Ok((key.as_str(), w))
        })
        .collect::<Result<_, PackErr>>()?;

    let shares = allocate_keyed_i64(scale, &share_weights)?;
    let tax_weights: Vec<(&str, i128)> = keys
        .iter()
        .zip(&shares)
        .map(|(k, (_, s))| (k.as_str(), i128::from(*s)))
        .collect();
    let rb_alloc = allocate_keyed_i64(rb_total, &tax_weights)?;

    let mut deltas = Vec::with_capacity(branches.len());
    for ((b, (_, share)), (_, rb_tax)) in branches.iter().zip(shares).zip(rb_alloc) {
        deltas.push(make_delta(
            "TREASURY_LIABILITY",
            share,
            rb_tax,
            acc_pay,
            Some("RU:CIT:APP5:RB"),
            jcs_obj(&[
                ("is_head", JVal::Bool(b.is_head)),
                ("kpp", JVal::Str(b.kpp.into())),
                ("oktmo", JVal::Str(b.oktmo.into())),
                ("rb_tax", wire_money(rb_tax, ccy)),
                ("share_1e7", JVal::Int(share)),
                ("share_scale", JVal::Int(scale)),
            ]),
        ));
    }

    Ok(deltas)
}
