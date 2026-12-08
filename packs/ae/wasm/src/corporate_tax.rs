#![forbid(unsafe_code)]
use crate::{
    json::{JObj, req_bool, req_minor_str, req_obj, req_str},
    math::{PackErr, RoundingMode, checked_gl_i64, div_rounded_i128},
};

fn money(input: &JObj, key: &str) -> Result<i64, PackErr> {
    let money = req_obj(input, key)?;
    if req_str(money, "currency")? != "AED" {
        return Err(PackErr::invalid("corporate tax requires AED"));
    }
    req_minor_str(money, "minor")
}

/// Computes the CT payable and carries the historical SBR revenue breach forward.
pub fn corporate_tax(input: &JObj) -> Result<(i64, bool), PackErr> {
    let revenue = money(input, "revenue")?;
    let profit = money(input, "taxable_income")?.max(0);
    if revenue < 0 {
        return Err(PackErr::invalid("negative gross revenue"));
    }
    let breached = req_bool(input, "prior_period_sbr_breached")? || revenue > 300_000_000;
    let end = req_str(input, "period_end")?;
    if end.len() != 10
        || !end.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        })
    {
        return Err(PackErr::invalid("invalid period end"));
    }
    let year: u16 = end[..4]
        .parse()
        .map_err(|_| PackErr::invalid("invalid year"))?;
    let month = &end[5..7];
    let last = match month {
        "02" if year.is_multiple_of(4)
            && (!year.is_multiple_of(100) || year.is_multiple_of(400)) =>
        {
            29
        }
        "02" => 28,
        "04" | "06" | "09" | "11" => 30,
        "01" | "03" | "05" | "07" | "08" | "10" | "12" => 31,
        _ => return Err(PackErr::invalid("invalid month")),
    };
    let day: u8 = end[8..]
        .parse()
        .map_err(|_| PackErr::invalid("invalid day"))?;
    if !(1..=last).contains(&day) {
        return Err(PackErr::invalid("invalid day"));
    }
    let base = if req_bool(input, "is_qfzp")? {
        let nonqual = money(input, "nonqualifying_revenue")?;
        if !(0..=revenue).contains(&nonqual) {
            return Err(PackErr::invalid("invalid nonqualifying revenue"));
        }
        if nonqual <= (revenue / 20).min(500_000_000) {
            money(input, "nonqualifying_income")?.max(0)
        } else {
            profit
        }
    } else if req_bool(input, "elected_sbr")?
        && !breached
        && req_bool(input, "resident")?
        && !req_bool(input, "mne_group")?
        && ("2023-06-01"..="2029-12-31").contains(&end)
    {
        0
    } else {
        (profit - 37_500_000).max(0)
    };
    Ok((
        checked_gl_i64(
            div_rounded_i128(i128::from(base) * 9, 100, RoundingMode::HalfUp)?,
            "CT",
        )?,
        breached,
    ))
}
