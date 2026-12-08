//! Cumulative advances, regional rate eligibility and insurance reductions.
use super::{Context, attr, delta};
use crate::json::{JObj, JVal, jcs_obj, req_bool, req_i64, req_obj, req_str};
use crate::math::{PackErr, checked_gl_i64};
use crate::vat::DeltaOut;
use alloc::{vec, vec::Vec};

fn regional_rate(
    ctx: &Context<'_>,
    batch: &JObj,
    year: i64,
    standard: i64,
) -> Result<i64, PackErr> {
    let Some(value) = batch.get("regional_election") else {
        return Ok(standard);
    };
    let election = crate::json::as_obj(value, "regional_election")?;
    let code = req_str(election, "okved")?;
    let list = req_obj(req_obj(ctx.catalog, "okved_4176r")?, "classes")?;
    let digits: alloc::string::String = code.chars().filter(|&c| c != '.').collect();
    if !(4..=6).contains(&digits.len())
        || !digits.bytes().all(|b| b.is_ascii_digit())
        || code.as_bytes().get(2) != Some(&b'.')
        || (digits.len() > 4 && code.as_bytes().get(5) != Some(&b'.'))
        || code.len() != digits.len() + 1 + usize::from(digits.len() > 4)
    {
        return Err(PackErr::invalid(
            "expected a registered OKVED activity code",
        ));
    }
    let eligible = req_str(list, "codes")?
        .split_whitespace()
        .any(|c| c == &code[..2])
        && !req_str(list, "exclusions")?
            .split_whitespace()
            .any(|s| code.starts_with(s));
    if !eligible {
        return Ok(standard);
    }
    let proposed = req_i64(election, "new_rate_num")?;
    let previous = req_i64(election, "previous_rate_num")?;
    let floor = attr(
        ctx.policy,
        match req_str(batch, "basis")? {
            "INCOME" => "income_regional_floor_num",
            _ => "profit_regional_floor_num",
        },
    )?;
    if !(floor..=standard).contains(&proposed) || !(floor..=standard).contains(&previous) {
        return Err(PackErr::invalid("regional rate outside federal limits"));
    }
    if election
        .get("relocation_year")
        .is_some_and(|y| y != &JVal::Null)
    {
        let relocated = req_i64(election, "relocation_year")?;
        if !(1..=year).contains(&relocated) {
            return Err(PackErr::invalid("invalid relocation year"));
        }
        if year - relocated < attr(ctx.policy, "relocation_years")? {
            return Ok(previous.max(proposed));
        }
    }
    Ok(proposed)
}

pub(super) fn run(batch: &JObj, ctx: &Context<'_>) -> Result<Vec<DeltaOut>, PackErr> {
    let year = req_i64(batch, "tax_year")?;
    let annual = ctx.year(year)?;
    let period = req_str(batch, "period")?;
    if !matches!(period, "Q1" | "H1" | "9M" | "YEAR") {
        return Err(PackErr::invalid("unknown advance period"));
    }
    let profit = match req_str(batch, "basis")? {
        "INCOME" => false,
        "INCOME_LESS_EXPENSE" => true,
        _ => return Err(PackErr::invalid("unknown tax basis")),
    };
    let income = ctx.money(batch, "ytd_income")?;
    let expense = ctx.money(batch, "ytd_expense")?;
    let previous = ctx.money(batch, "prior_advances")?;
    let employee_paid = ctx.money(batch, "employee_contributions_paid")?;
    let carry = ctx.money(batch, "additional_carry_in")?;
    let ip = req_bool(batch, "individual_entrepreneur")?;
    let employees = req_bool(batch, "has_employees")?;
    if expense < 0
        || employee_paid < 0
        || previous < 0
        || carry < 0
        || (!ip && carry != 0)
        || (!employees && employee_paid != 0)
    {
        return Err(PackErr::invalid("invalid cumulative tax facts"));
    }
    let base = if profit { income - expense } else { income }.max(0);
    let standard = attr(
        ctx.policy,
        if profit {
            "profit_rate_num"
        } else {
            "income_rate_num"
        },
    )?;
    let rate = regional_rate(ctx, batch, year, standard)?;
    let den = attr(ctx.policy, "rate_den")?;
    let ordinary = ctx.share(base, rate, den)?;
    let minimum = if profit && period == "YEAR" {
        ctx.share(income.max(0), attr(ctx.policy, "minimum_num")?, den)?
    } else {
        0
    };
    let assessed = ordinary.max(minimum);
    let extra = if ip {
        let over = (base - attr(ctx.policy, "ip_floor_minor")?).max(0);
        ctx.share(over, attr(ctx.policy, "ip_additional_num")?, den)?
            .min(attr(annual, "ip_max_minor")?)
    } else {
        0
    };
    let available = checked_gl_i64(
        i128::from(extra) + i128::from(carry),
        "additional contributions",
    )?;
    let fixed = if ip {
        attr(annual, "ip_fixed_minor")?
    } else {
        0
    };
    // Expense-basis contributions are already in the confirmed expense series.
    let ceiling = if profit {
        0
    } else if employees {
        // A statutory reduction cap is an upper bound, including at a half-minor tie.
        checked_gl_i64(
            crate::math::div_rounded_i128(
                i128::from(assessed) * i128::from(attr(ctx.policy, "employee_limit_num")?),
                i128::from(den),
                crate::math::parse_rounding_mode(req_str(ctx.policy, "cap_rounding_mode")?)?,
            )?,
            "reduction cap",
        )?
    } else {
        assessed
    };
    let used_fixed = (employee_paid + fixed).min(ceiling);
    let used_extra = available.min(ceiling - used_fixed);
    let ytd = assessed - used_fixed - used_extra;
    let due = ytd - previous;
    Ok(vec![delta(
        "TREASURY_LIABILITY",
        0,
        due,
        jcs_obj(&[
            ("advance_due", ctx.wire(due)),
            ("ytd_assessed", ctx.wire(ytd)),
            ("tax_base", ctx.wire(base)),
            ("annual_minimum", ctx.wire(minimum)),
            ("additional_unclaimed", ctx.wire(available - used_extra)),
            ("additional_used", ctx.wire(used_extra)),
            ("rate_num", JVal::Int(rate)),
            ("rate_den", JVal::Int(den)),
        ]),
    )])
}
