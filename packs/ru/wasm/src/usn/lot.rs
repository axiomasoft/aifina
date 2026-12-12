//! Pure `#![no_std]` USN lot quantity scaling (`QtyScaled11` -> `QtyMicro`), accumulation, and delta rules.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use super::date_parts;
use crate::json::{JObj, JVal, as_obj, jcs_obj, opt_str, req_arr, req_obj, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::{PackErr, parse_i64_str};
use crate::osno::money_field;
use crate::vat::codec::wire_money;

// A host may supply one lock for the event or a complete calendar for catch-up
// batches. A supplied calendar must cover every date we would post to.
pub(super) fn open_period(facts: &JObj, date: &str) -> Result<(), PackErr> {
    let locked = || {
        PackErr::new(
            "aifina.tax.period_locked",
            format!("filing period closed on {date}"),
            "Choose an open period",
        )
    };
    if facts.contains_key("period_lock_status") && req_str(facts, "period_lock_status")? != "OPEN" {
        return Err(locked());
    }
    if facts.contains_key("period_locks") {
        let mut covered = false;
        for value in req_arr(facts, "period_locks")? {
            let period = as_obj(value, "period")?;
            let start = req_str(period, "period_start")?;
            let end = req_str(period, "period_end")?;
            date_parts(start)?;
            date_parts(end)?;
            if start <= date && date <= end {
                if req_str(period, "lock_status")? != "OPEN" {
                    return Err(locked());
                }
                covered = true;
            }
        }
        if !covered {
            return Err(locked());
        }
    }
    Ok(())
}

// The threshold planner supplies one effective mode for the whole filing unit.
// Older snapshots request an explicit cut on a single row.
pub(super) fn full_credit(batch: &JObj, catalog: &JObj) -> Result<Option<bool>, PackErr> {
    let Some(mode) = opt_str(batch, "effective_vat_mode")? else {
        return Ok(None);
    };
    let rule = req_obj(req_obj(catalog, "usn_vat_mode")?, mode)?;
    match req_str(rule, "deduction_mode")? {
        "FULL_CREDIT" => Ok(Some(true)),
        "NO_CREDIT" => Ok(Some(false)),
        _ => Err(PackErr::invalid("unknown deduction mode")),
    }
}

fn parse_i128_str(s: &str) -> Result<i128, PackErr> {
    s.parse::<i128>()
        .map_err(|_| PackErr::invalid(format!("expected decimal i128 string, got `{s}`")))
}

/// Evaluates `ru.usn.lot_delta` under `aifina:localization@2.0.0`.
pub fn evaluate_lot_delta(
    req: &BatchEvalRequest,
    policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    open_period(facts, &req.effective_date)?;
    let usn_pol = req_obj(policy, "usn")?;
    let scale_factor = parse_i128_str(req_str(usn_pol, "qty_scaled11_to_micro_factor")?)?;
    if scale_factor <= 0 {
        return Err(PackErr::invalid("qty_scaled11_to_micro_factor must be > 0"));
    }

    let kind = req_str(facts, "event_kind")?;
    let scaled = parse_i128_str(req_str(facts, "qty_scaled11")?)?;
    if scaled % scale_factor != 0 {
        return Err(PackErr::invalid("quantity exceeds warehouse precision"));
    }
    let qty =
        i64::try_from(scaled / scale_factor).map_err(|_| PackErr::invalid("qty_micro overflow"))?;

    let ccy = req_str(facts, "currency")?;
    let amount = money_field(facts, "amount", ccy)?;
    let vat = money_field(facts, "vat", ccy)?;

    let (mut d_rec, mut d_sold, mut d_short, mut d_net, mut d_vat, mut d_paid) =
        (0_i64, 0_i64, 0_i64, 0_i64, 0_i64, 0_i64);
    match kind {
        "RECEIPT" if qty > 0 && amount >= 0 && vat >= 0 => {
            d_rec = qty;
            d_net = amount;
            d_vat = vat;
        }
        "SUPPLIER_PAY" if amount >= 0 => d_paid = amount,
        "CUSTOMER_SALE" if qty > 0 => d_sold = qty,
        "CUSTOMER_RETURN" if qty != 0 => {
            d_sold = qty
                .checked_abs()
                .and_then(i64::checked_neg)
                .ok_or_else(|| PackErr::invalid("return overflow"))?;
        }
        "SHORTAGE_WRITEOFF" if qty > 0 => d_short = qty,
        "SUPPLIER_RETRO_DISCOUNT_UKD" if amount <= 0 && vat <= 0 => {
            d_net = amount;
            d_vat = vat;
        }
        "LOT_VAT_REGIME_CUT" | "LOT_VAT_REGIME_RESTORE" => {}
        _ => return Err(PackErr::invalid("unsupported lot document or invalid sign")),
    }

    let cur = req_obj(facts, "current_state")?;
    let add = |k: &str, d: i64| -> Result<i64, PackErr> {
        let base = parse_i64_str(req_str(cur, k)?)?;
        base.checked_add(d)
            .ok_or_else(|| PackErr::invalid("lot accumulation overflow"))
    };

    let next_rec = add("received", d_rec)?;
    let next_sold = add("sold", d_sold)?;
    let next_short = add("shortage", d_short)?;
    let next_net = add("net_minor", d_net)?;
    let next_vat = add("vat_minor", d_vat)?;
    let next_paid = add("paid_minor", d_paid)?;

    let res_jcs = jcs_obj(&[
        ("event_kind", JVal::Str(kind.into())),
        ("next_net", wire_money(next_net, ccy)),
        ("next_paid", wire_money(next_paid, ccy)),
        ("next_received_micro", JVal::Str(next_rec.to_string())),
        ("next_shortage_micro", JVal::Str(next_short.to_string())),
        ("next_sold_micro", JVal::Str(next_sold.to_string())),
        ("next_vat", wire_money(next_vat, ccy)),
    ]);
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "lot_delta",
        res_jcs.clone(),
    );
    Ok((vec![item], res_jcs))
}
