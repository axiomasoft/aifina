//! Corporate profit tax 25% (`8%` FB + `17%` RB; IT `5%` FB + `0%` RB), FIFO loss cap `<= 50%`,
//! depreciation bonus recapture, and 3-channel PBU 18/02 No. 121n (`PNL | OCI | EQUITY`).

#![forbid(unsafe_code)]

use alloc::{format, vec, vec::Vec};

use crate::json::{
    JObj, JVal, as_obj, jcs_obj, opt_bool, opt_str, parse_json, req_arr, req_bool, req_i64, req_str,
};
use crate::math::{PackErr, RoundingMode, parse_rounding_mode};
use crate::osno::{
    add_i64, attr_i64, coa_role, make_delta, money_field, mul_div, opt_money_field, parse_iso_date,
    policy_obj, policy_rm, sub_i64, wire_money,
};
use crate::vat::DeltaOut;

/// Evaluates `RU_OSNO_PROFIT_25`: YTD base, depreciation bonus/recapture, FIFO loss pool (`<= 50%`),
/// aggregate-first `MoneyAllocation` (FB/RB), IT 5% preference, and cumulative/advance deltas.
pub fn run_profit_tax_25(snapshot: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let root = parse_json(snapshot)?;
    let batch = as_obj(&root, "batch")?;
    let pol = policy_obj(batch, "osno")?;
    let ccy = req_str(pol, "currency")?;
    let tax_rm = policy_rm(pol, "rounding_mode")?;
    let diff_rm = policy_rm(pol, "diff_rounding_mode")?;
    let rate_den = attr_i64(pol, "rate_den")?;
    let rep_date = req_str(batch, "reporting_date")?;
    let cap_until = req_str(pol, "loss_50pct_cap_until")?;
    parse_iso_date(rep_date)?;
    parse_iso_date(cap_until)?;

    let raw_base = money_field(batch, "ytd_tax_base_before_adjustments", ccy)?;
    let (bonus_ded, bonus_rec) = eval_depr_bonus(batch, pol, ccy, diff_rm)?;
    let base_before = add_i64(sub_i64(raw_base, bonus_ded, "base")?, bonus_rec, "base")?;
    let (loss_used, loss_rem, fifo) =
        apply_fifo_losses(batch, pol, ccy, rep_date, cap_until, base_before, diff_rm)?;
    let base = sub_i64(base_before, loss_used, "taxable_base")?.max(0);

    let is_it = is_it_eligible(batch, pol, ccy)?;
    let (k_tot, k_fb) = if is_it {
        ("it_total_num", "it_fb_num")
    } else {
        ("std_total_num", "std_fb_num")
    };
    let (tot_num, fb_num) = (attr_i64(pol, k_tot)?, attr_i64(pol, k_fb)?);

    // Aggregate-first MoneyAllocation: round total first, then FB; RB = total - FB (0 ruble loss).
    let total_tax = mul_div(base, tot_num, rate_den, tax_rm, "total_cit")?;
    let fb_tax = mul_div(base, fb_num, rate_den, tax_rm, "fb_cit")?;
    let rb_tax = sub_i64(total_tax, fb_tax, "rb_cit")?;
    let prior_fb = opt_money_field(batch, "prior_assessed_fb", ccy)?;
    let prior_rb = opt_money_field(batch, "prior_assessed_rb", ccy)?;
    let (d_fb, d_rb) = (
        sub_i64(fb_tax, prior_fb, "d_fb")?,
        sub_i64(rb_tax, prior_rb, "d_rb")?,
    );

    let adv_mode = opt_str(batch, "advance_mode")?.unwrap_or("QUARTERLY_ONE_THIRD");
    let adv_den = attr_i64(pol, "advance_fraction_den")?;
    let (adv_fb, adv_rb) = match adv_mode {
        "QUARTERLY_ONE_THIRD" => (
            mul_div(d_fb.max(0), 1, adv_den, tax_rm, "adv_fb")?,
            mul_div(d_rb.max(0), 1, adv_den, tax_rm, "adv_rb")?,
        ),
        "MONTHLY_ACTUAL" => (0, 0),
        _ => {
            return Err(PackErr::invalid(format!(
                "unknown advance_mode `{adv_mode}`"
            )));
        }
    };

    let acc_pay = coa_role(batch, "profit_tax_payable")?;
    let acc_cur = coa_role(batch, "profit_tax_current")?;
    let kpp = opt_str(batch, "kpp")?.unwrap_or("");
    let oktmo = opt_str(batch, "oktmo")?.unwrap_or("");
    let budget_delta =
        |tag: &str, budget: &str, ytd: i64, delta: i64, adv: i64, extra: &[(&str, JVal)]| {
            let mut f = vec![
                ("advance_mode", JVal::Str(adv_mode.into())),
                ("budget", JVal::Str(budget.into())),
                ("debit_account", JVal::Str(acc_cur.into())),
                ("is_it_rate", JVal::Bool(is_it)),
                ("kpp", JVal::Str(kpp.into())),
                ("monthly_advance", wire_money(adv, ccy)),
                ("oktmo", JVal::Str(oktmo.into())),
                ("tax_delta", wire_money(delta, ccy)),
                ("tax_ytd", wire_money(ytd, ccy)),
                ("taxable_base", wire_money(base, ccy)),
            ];
            f.extend_from_slice(extra);
            make_delta(
                "TREASURY_LIABILITY",
                base,
                delta,
                acc_pay,
                Some(tag),
                jcs_obj(&f),
            )
        };
    let (fb_tag, rb_tag) = if is_it {
        ("RU:CIT:L02:L190:FB_IT", "RU:CIT:L02:L200:RB_IT")
    } else {
        ("RU:CIT:L02:L190:FB", "RU:CIT:L02:L200:RB")
    };
    let mut deltas = vec![
        budget_delta(
            fb_tag,
            "FB",
            fb_tax,
            d_fb,
            adv_fb,
            &[
                ("depr_bonus_deducted", wire_money(bonus_ded, ccy)),
                ("depr_bonus_recaptured", wire_money(bonus_rec, ccy)),
                ("loss_remaining_total", wire_money(loss_rem, ccy)),
                ("loss_used_total", wire_money(loss_used, ccy)),
                ("total_tax_ytd", wire_money(total_tax, ccy)),
            ],
        ),
        budget_delta(rb_tag, "RB", rb_tax, d_rb, adv_rb, &[]),
    ];
    if !fifo.is_empty() {
        let ona = mul_div(loss_rem, tot_num, rate_den, diff_rm, "loss_ona_09")?;
        let acc_ona = coa_role(batch, "deferred_tax_asset")?;
        let acc_pnl = coa_role(batch, "pbu18_pnl")?;
        deltas.push(make_delta(
            "LOSS_CARRYFORWARD",
            loss_used,
            ona,
            acc_ona,
            Some("RU:CIT:APP4:LOSS_CAP"),
            jcs_obj(&[
                ("channel", JVal::Str("PNL".into())),
                ("channel_account", JVal::Str(acc_pnl.into())),
                ("closing_ona_09", wire_money(ona, ccy)),
                ("fifo_lots", JVal::Array(fifo)),
                ("loss_remaining", wire_money(loss_rem, ccy)),
                ("loss_used", wire_money(loss_used, ccy)),
            ]),
        ));
    }
    Ok(deltas)
}

fn eval_depr_bonus(
    batch: &JObj,
    pol: &JObj,
    ccy: &str,
    rm: RoundingMode,
) -> Result<(i64, i64), PackErr> {
    let Some(JVal::Array(items)) = batch.get("depr_bonus_items") else {
        return Ok((0, 0));
    };
    let (den, std_n, hi_n, rec_y) = (
        attr_i64(pol, "rate_den")?,
        attr_i64(pol, "depr_bonus_std_num")?,
        attr_i64(pol, "depr_bonus_high_num")?,
        attr_i64(pol, "depr_bonus_recapture_years")?,
    );
    let (mut ded, mut rec) = (0_i64, 0_i64);
    for iv in items {
        let it = as_obj(iv, "depr_bonus_item")?;
        let cost = money_field(it, "cost", ccy)?;
        if cost < 0 {
            return Err(PackErr::invalid("negative fixed-asset cost"));
        }
        let num = if req_bool(it, "high_group")? {
            hi_n
        } else {
            std_n
        };
        let bonus = mul_div(cost, num, den, rm, "depr_bonus")?;
        if opt_bool(it, "recapture_related_sale", false)? {
            if req_i64(it, "years_since_commissioning")? < rec_y {
                rec = add_i64(rec, bonus, "recapture")?;
            }
        } else {
            ded = add_i64(ded, bonus, "deduction")?;
        }
    }
    Ok((ded, rec))
}

fn apply_fifo_losses(
    batch: &JObj,
    pol: &JObj,
    ccy: &str,
    rep_date: &str,
    cap_until: &str,
    base_before: i64,
    rm: RoundingMode,
) -> Result<(i64, i64, Vec<JVal>), PackErr> {
    let Some(JVal::Array(lots)) = batch.get("loss_pool_fifo") else {
        return Ok((0, 0, Vec::new()));
    };
    let max_ded = if base_before <= 0 {
        0
    } else if rep_date <= cap_until {
        mul_div(
            base_before,
            attr_i64(pol, "loss_cap_num")?,
            attr_i64(pol, "loss_cap_den")?,
            rm,
            "loss_cap",
        )?
    } else {
        base_before
    };
    let (mut used, mut rem_tot, mut meta) = (0_i64, 0_i64, Vec::with_capacity(lots.len()));
    for lv in lots {
        let lot = as_obj(lv, "loss_lot")?;
        let rem = money_field(lot, "remaining", ccy)?;
        if rem < 0 {
            return Err(PackErr::invalid("negative loss pool remaining amount"));
        }
        let take = rem.min((max_ded - used).max(0));
        let after = rem - take;
        used = add_i64(used, take, "loss_used")?;
        rem_tot = add_i64(rem_tot, after, "loss_remaining")?;
        let lid = JVal::Str(req_str(lot, "loss_id")?.into());
        let oyr = JVal::Int(req_i64(lot, "origin_year")?);
        meta.push(JVal::Object(JObj::from([
            ("loss_id".into(), lid),
            ("origin_year".into(), oyr),
            ("remaining_after".into(), wire_money(after, ccy)),
            ("used".into(), wire_money(take, ccy)),
        ])));
    }
    Ok((used, rem_tot, meta))
}

fn is_it_eligible(batch: &JObj, pol: &JObj, ccy: &str) -> Result<bool, PackErr> {
    if !opt_bool(batch, "is_accredited_it", false)? {
        return Ok(false);
    }
    let tot = opt_money_field(batch, "total_revenue", ccy)?;
    let it_r = opt_money_field(batch, "it_profile_revenue", ccy)?;
    if tot <= 0 || it_r < 0 || it_r > tot {
        return Ok(false);
    }
    let lhs = i128::from(it_r) * i128::from(attr_i64(pol, "it_revenue_share_den")?);
    let rhs = i128::from(tot) * i128::from(attr_i64(pol, "it_revenue_share_num")?);
    Ok(lhs >= rhs)
}

/// Evaluates `RU_OSNO_PBU18_121N` / `ru.cit.pbu18_balance_method` across `PNL | OCI | EQUITY`.
pub fn run_pbu18_121n(snapshot: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let root = parse_json(snapshot)?;
    let batch = as_obj(&root, "batch")?;
    let pol = policy_obj(batch, "osno")?;
    let ccy = req_str(pol, "currency")?;
    let rm = match opt_str(batch, "rounding_mode")? {
        Some(raw) => parse_rounding_mode(raw)?,
        None => policy_rm(pol, "diff_rounding_mode")?,
    };
    parse_iso_date(req_str(batch, "reporting_date")?)?;
    let old_den = req_i64(batch, "old_rate_den")?;
    let new_num = req_i64(batch, "new_rate_num")?;
    let new_den = req_i64(batch, "new_rate_den")?;
    if old_den <= 0 || new_den <= 0 || new_num < 0 {
        return Err(PackErr::invalid("invalid PBU 18/02 tax rate"));
    }

    let (mut ch_rate, mut ch_move) = ([0_i64; 3], [0_i64; 3]);
    let (mut o_ona, mut o_ono, mut c_ona, mut c_ono) = (0_i64, 0_i64, 0_i64, 0_i64);
    for iv in req_arr(batch, "balance_items")? {
        let it = as_obj(iv, "balance_item")?;
        let open_td = money_field(it, "opening_td", ccy)?;
        let carry = money_field(it, "carrying_amount", ccy)?;
        let tb = money_field(it, "tax_base", ccy)?;
        let ona = money_field(it, "opening_ona", ccy)?;
        let ono = money_field(it, "opening_ono", ccy)?;
        if ona < 0 || ono < 0 {
            return Err(PackErr::invalid("opening ONA/ONO must be >= 0"));
        }
        let close_td = match req_str(it, "kind")? {
            "ASSET" => sub_i64(carry, tb, "close_td")?,
            "LIABILITY" => sub_i64(tb, carry, "close_td")?,
            "LOSS_CARRYFORWARD" => -tb.abs(),
            k => return Err(PackErr::invalid(format!("unknown balance item kind `{k}`"))),
        };
        let open_net = sub_i64(ona, ono, "open_net")?;
        let reval = mul_div(-open_td, new_num, new_den, rm, "reval_open")?;
        let close_net = mul_div(-close_td, new_num, new_den, rm, "close_net")?;
        let (cn_a, cn_o) = if close_net >= 0 {
            (close_net, 0)
        } else {
            (0, -close_net)
        };
        o_ona = add_i64(o_ona, ona, "o_ona")?;
        o_ono = add_i64(o_ono, ono, "o_ono")?;
        c_ona = add_i64(c_ona, cn_a, "c_ona")?;
        c_ono = add_i64(c_ono, cn_o, "c_ono")?;
        let idx = match req_str(it, "origin_channel")? {
            "PNL" => 0,
            "OCI" => 1,
            "EQUITY" => 2,
            c => return Err(PackErr::invalid(format!("unknown PBU18 channel `{c}`"))),
        };
        ch_rate[idx] = add_i64(ch_rate[idx], sub_i64(reval, open_net, "rc")?, "ch_rate")?;
        ch_move[idx] = add_i64(ch_move[idx], sub_i64(close_net, reval, "mv")?, "ch_move")?;
    }

    let (d_ona, d_ono) = (
        sub_i64(c_ona, o_ona, "d_ona")?,
        sub_i64(c_ono, o_ono, "d_ono")?,
    );
    let mut sum_ch = 0_i64;
    for i in 0..3 {
        sum_ch = add_i64(sum_ch, add_i64(ch_rate[i], ch_move[i], "ch")?, "sum_ch")?;
    }
    if sub_i64(d_ona, d_ono, "net_dt")? != sum_ch {
        return Err(PackErr::new(
            "aifina.tax.pbu18_conservation_violation",
            "PBU 18/02 3-channel conservation violated",
            "Verify opening ONA/ONO consistency",
        ));
    }

    let acc_profit = money_field(batch, "accounting_profit_before_tax", ccy)?;
    let cur_cit = money_field(batch, "current_cit_declaration", ccy)?;
    let cond_cit = mul_div(acc_profit, new_num, new_den, rm, "conditional_cit")?;
    let perm_diff = add_i64(
        sub_i64(cur_cit, cond_cit, "perm")?,
        add_i64(ch_rate[0], ch_move[0], "pnl")?,
        "perm",
    )?;

    let (acc_ona, acc_ono) = (
        coa_role(batch, "deferred_tax_asset")?,
        coa_role(batch, "deferred_tax_liability")?,
    );
    let chs = [
        ("PNL", coa_role(batch, "pbu18_pnl")?),
        ("OCI", coa_role(batch, "pbu18_oci")?),
        ("EQUITY", coa_role(batch, "pbu18_equity")?),
    ];
    let mut deltas = Vec::with_capacity(4);
    for (i, (name, acc)) in chs.into_iter().enumerate() {
        let net = add_i64(ch_rate[i], ch_move[i], "ch_net")?;
        let gl = if net >= 0 { acc_ona } else { acc_ono };
        deltas.push(make_delta(
            "BOOK_TAX_DIFF_TEMP",
            0,
            net,
            gl,
            Some("RU:PBU18:TEMP"),
            jcs_obj(&[
                ("channel", JVal::Str(name.into())),
                ("channel_account", JVal::Str(acc.into())),
                ("closing_ona_total", wire_money(c_ona, ccy)),
                ("closing_ono_total", wire_money(c_ono, ccy)),
                ("net_change", wire_money(net, ccy)),
                ("period_movement_net", wire_money(ch_move[i], ccy)),
                ("rate_change_net", wire_money(ch_rate[i], ccy)),
                ("total_delta_ona", wire_money(d_ona, ccy)),
                ("total_delta_ono", wire_money(d_ono, ccy)),
            ]),
        ));
    }
    deltas.push(make_delta(
        "BOOK_TAX_DIFF_PERM",
        acc_profit,
        perm_diff,
        chs[0].1,
        Some("RU:PBU18:PERM"),
        jcs_obj(&[
            ("channel", JVal::Str("PNL".into())),
            ("channel_account", JVal::Str(chs[0].1.into())),
            ("conditional_cit", wire_money(cond_cit, ccy)),
            ("current_cit_declaration", wire_money(cur_cit, ccy)),
            ("permanent_tax_diff_pnl", wire_money(perm_diff, ccy)),
        ]),
    ));
    Ok(deltas)
}
