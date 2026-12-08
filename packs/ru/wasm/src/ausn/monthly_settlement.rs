//! Automated simplified tax regime (`AUSN 8% / 20%`, min `3%`, protocol `1.3.3`, SFR `69.11`).
//! Zero floats, zero I/O, zero hardcoded statutory tax literals.

#![forbid(unsafe_code)]

use alloc::{format, string::String, string::ToString, vec, vec::Vec};

use crate::json::{
    JVal, as_obj, jcs_obj, opt_bool, opt_str, parse_json, req_arr, req_bool, req_i64, req_obj,
    req_str,
};
use crate::math::PackErr;
use crate::osno::{
    add_i64, attr_i64, coa_role, make_delta, money_field, mul_div, policy_obj, policy_rm, sub_i64,
    wire_money,
};
use crate::vat::DeltaOut;

fn next_month_day(year: i64, month: u8, day: i64) -> String {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    format!("{ny:04}-{nm:02}-{day:02}")
}

/// Evaluates `RU_AUSN_MONTHLY`: eligibility, declaration exemptions, authorized bank,
/// `8%`/`20%` with `3%` floor & loss carryforward, and fixed SFR `69.11` (`1/12`).
pub fn run_ausn_monthly(snapshot: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let root = parse_json(snapshot)?;
    let batch = as_obj(&root, "batch")?;
    let catalog = req_obj(batch, "catalog_attrs")?;
    let pol = policy_obj(batch, "ausn")?;
    let (ccy, rm, den) = (
        req_str(pol, "currency")?,
        policy_rm(pol, "rounding_mode")?,
        attr_i64(pol, "rate_den")?,
    );
    let fail = |c, d| PackErr::new(c, d, "Verify signed AUSN .atcp policy");

    if let Some(decl) = opt_str(batch, "requested_declaration")?
        && req_str(pol, "exempt_declarations")?
            .split_whitespace()
            .any(|d| d == decl)
    {
        return Err(fail(
            "aifina.tax.declaration_exempt_on_ausn",
            format!("declaration `{decl}` blocked under AUSN"),
        ));
    }
    if !req_bool(batch, "is_ausn_authorized_bank")? {
        return Err(fail(
            "aifina.tax.ausn_bank_not_authorized",
            "bank is not in AUSN authorized registry".into(),
        ));
    }
    let (hc, br) = (
        req_i64(batch, "avg_headcount")?,
        req_i64(batch, "branches_count")?,
    );
    if hc < 0
        || br < 0
        || hc > attr_i64(pol, "max_headcount")?
        || br > attr_i64(pol, "max_branches")?
    {
        return Err(fail(
            "aifina.tax.ausn_eligibility_violated",
            "headcount or branch count exceeds AUSN limits".into(),
        ));
    }

    let period_month = req_str(batch, "period_month")?;
    if period_month.len() != 7 {
        return Err(PackErr::invalid(format!(
            "expected YYYY-MM, got `{period_month}`"
        )));
    }
    let (year, month, _) = crate::usn::date_parts(&format!("{period_month}-01"))?;
    let object = req_str(batch, "ausn_object")?;
    if !matches!(object, "INCOME_8" | "INCOME_MINUS_EXP_20") {
        return Err(PackErr::invalid(format!("unknown ausn_object `{object}`")));
    }

    let ytd_before = money_field(batch, "ytd_income_before_month", ccy)?;
    let prior_loss = money_field(batch, "prior_loss_pool", ccy)?;
    if ytd_before < 0 || prior_loss < 0 {
        return Err(PackErr::invalid(
            "ytd_income_before_month and prior_loss_pool must be >= 0",
        ));
    }

    let (mut inc, mut exp, mut non_tax, mut confirmed) = (0_i64, 0_i64, 0_i64, 0_i64);
    for ov in req_arr(batch, "operations")? {
        let op = as_obj(ov, "operation")?;
        let amt = money_field(op, "amount", ccy)?;
        if amt < 0 {
            return Err(PackErr::invalid("operation amount must be >= 0"));
        }
        if opt_bool(op, "confirmed", true)? {
            confirmed += 1;
        }
        match req_str(op, "classification")? {
            "TAXABLE_INC" => inc = add_i64(inc, amt, "month_inc")?,
            "TAXABLE_EXP" => exp = add_i64(exp, amt, "month_exp")?,
            "NON_TAXABLE" => non_tax = add_i64(non_tax, amt, "non_taxable")?,
            k => {
                return Err(PackErr::invalid(format!(
                    "unknown AUSN classification `{k}`"
                )));
            }
        }
    }

    let ytd_after = add_i64(ytd_before, inc, "ytd_after")?;
    if ytd_after > attr_i64(pol, "ytd_income_cap_minor")? {
        return Err(fail(
            "aifina.tax.ausn_eligibility_violated",
            "YTD income exceeds AUSN cap".into(),
        ));
    }

    let (base, ord, min_t, fin, min_on, used, carry) = if object == "INCOME_8" {
        let t = mul_div(inc, attr_i64(pol, "income_rate_num")?, den, rm, "ausn_inc8")?;
        (inc, t, 0, t, false, 0, prior_loss)
    } else {
        let raw = sub_i64(inc, exp, "raw_profit")?;
        let (b, u, c) = if raw > 0 {
            let u = raw.min(prior_loss);
            (raw - u, u, prior_loss - u)
        } else {
            let add = raw
                .checked_neg()
                .ok_or_else(|| PackErr::invalid("loss neg"))?;
            (0, 0, add_i64(prior_loss, add, "loss_carry_out")?)
        };
        let o = mul_div(b, attr_i64(pol, "profit_rate_num")?, den, rm, "ausn_prof20")?;
        let m = mul_div(
            inc,
            attr_i64(pol, "min_tax_rate_num")?,
            den,
            rm,
            "ausn_min3",
        )?;
        (b, o, m, o.max(m), m > o, u, c)
    };

    let sfr_yr = req_obj(req_obj(catalog, "ausn_sfr_year")?, &year.to_string())?;
    let annual_sfr = attr_i64(sfr_yr, "annual_injury_minor")?;
    let sfr_mo = mul_div(
        annual_sfr,
        1,
        attr_i64(pol, "months_per_year")?,
        rm,
        "sfr_monthly",
    )?;
    let deadline = next_month_day(year, month, attr_i64(pol, "bank_markup_deadline_day")?);
    let fns_on = next_month_day(year, month, attr_i64(pol, "fns_notify_day")?);
    let pay_on = next_month_day(year, month, attr_i64(pol, "payment_due_day")?);
    let fns_diff = match batch.get("fns_calculated_tax") {
        None | Some(JVal::Null) => JVal::Null,
        Some(_) => wire_money(
            sub_i64(
                money_field(batch, "fns_calculated_tax", ccy)?,
                fin,
                "fns_diff",
            )?,
            ccy,
        ),
    };
    let tag = if object == "INCOME_8" {
        "RU:AUSN:INC8:TAX"
    } else if min_on {
        "RU:AUSN:MIN3:TAX"
    } else {
        "RU:AUSN:PROF20:TAX"
    };
    Ok(vec![
        make_delta(
            "TREASURY_LIABILITY",
            base,
            fin,
            coa_role(batch, "ausn_payable")?,
            Some(tag),
            jcs_obj(&[
                ("ausn_object", JVal::Str(object.into())),
                ("bank_markup_deadline_on", JVal::Str(deadline)),
                ("confirmed_ops_count", JVal::Int(confirmed)),
                ("fns_diff", fns_diff),
                ("fns_notify_on", JVal::Str(fns_on)),
                ("local_projected_tax", wire_money(fin, ccy)),
                ("loss_carry_out", wire_money(carry, ccy)),
                ("loss_used", wire_money(used, ccy)),
                ("min_tax", wire_money(min_t, ccy)),
                ("min_tax_applied", JVal::Bool(min_on)),
                ("month_expense", wire_money(exp, ccy)),
                ("month_income", wire_money(inc, ccy)),
                ("non_taxable_total", wire_money(non_tax, ccy)),
                ("ordinary_tax", wire_money(ord, ccy)),
                ("payment_due_on", JVal::Str(pay_on)),
                ("period_month", JVal::Str(period_month.into())),
                (
                    "protocol_version",
                    JVal::Str(req_str(pol, "protocol_version")?.into()),
                ),
                ("unified_insurance_rate_num", JVal::Int(0)),
                ("ytd_income_after", wire_money(ytd_after, ccy)),
            ]),
        ),
        make_delta(
            "TREASURY_LIABILITY",
            annual_sfr,
            sfr_mo,
            coa_role(batch, "ausn_sfr_injury_payable")?,
            Some("RU:AUSN:SFR:69_11"),
            jcs_obj(&[
                ("annual_injury_tariff", wire_money(annual_sfr, ccy)),
                ("monthly_sfr_injury", wire_money(sfr_mo, ccy)),
                ("period_month", JVal::Str(period_month.into())),
                ("unified_insurance_rate_num", JVal::Int(0)),
            ]),
        ),
    ])
}
