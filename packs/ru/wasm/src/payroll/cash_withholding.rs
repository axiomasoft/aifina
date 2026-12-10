use super::*;
use alloc::collections::BTreeSet;

struct Group<'a> {
    name: &'a str,
    gross_before: i64,
    gross: i64,
    month_gross: i64,
    deducted_before: i64,
    month_deducted: i64,
}

impl<'a> Group<'a> {
    fn load(p: &Policy, name: &'a str, cash: i64, prior: &JObj) -> Result<Self, PackErr> {
        let amount = |key| sparse_amount(p, req_obj(prior, key)?, name);
        let gross_before = amount("gross_ytd")?;
        let deducted_before = amount("deduction_ytd")?;
        let month_deducted = amount("deduction_month")?;
        let prior_month = amount("gross_month")?;
        if !(0..=gross_before).contains(&prior_month)
            || !(0..=gross_before).contains(&deducted_before)
            || !(0..=deducted_before.min(prior_month)).contains(&month_deducted)
        {
            return Err(PackErr::invalid("inconsistent payroll accumulators"));
        }
        let gross = checked_gl_i64(i128::from(gross_before) + i128::from(cash), "gross YTD")?;
        Ok(Self {
            name,
            gross_before,
            gross,
            month_gross: prior_month + cash,
            deducted_before,
            month_deducted,
        })
    }
}

// Absence in a required, scoped ledger map means no prior movement for this key.
fn sparse_amount(p: &Policy, map: &JObj, key: &str) -> Result<i64, PackErr> {
    if map.contains_key(key) {
        p.amount(map, key)
    } else {
        Ok(0)
    }
}

fn child_entitlement(p: &Policy, count: i64, gross: i64) -> Result<i64, PackErr> {
    let amounts = encoded(p.tariffs, "amounts")?;
    let amounts = as_obj(&amounts, "deduction policy")?;
    if count < 0 {
        return Err(PackErr::invalid("negative child count"));
    }
    let subsequent = encoded(p.row, "child_subsequent")?;
    let subsequent = as_obj(&subsequent, "subsequent child amount")?;
    let entitlement = checked_gl_i64(
        i128::from(count.min(1)) * i128::from(p.amount(amounts, "child1DeductionMinor")?)
            + i128::from((count - 1).clamp(0, 1))
                * i128::from(p.amount(amounts, "child2DeductionMinor")?)
            + i128::from((count - 2).max(0)) * i128::from(req_minor_str(subsequent, "minor")?),
        "child entitlement",
    )?;
    if req_str(subsequent, "currency")? != p.currency || entitlement < 0 {
        return Err(PackErr::invalid("invalid child deduction"));
    }
    let cap = p.amount(amounts, "childDeductionIncomeCapMinor")?;
    if cap < 0 {
        return Err(PackErr::invalid("negative child deduction threshold"));
    }
    Ok(if gross > cap { 0 } else { entitlement })
}

pub(crate) fn run(snapshot: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let value = parse_json(snapshot)?;
    let batch = as_obj(&value, "cash snapshot")?;
    let date = req_str(batch, "cash_date")?;
    let (_, _, day) = parse_iso_date(date)?;
    let month = &date[..7];
    let p = Policy::load(batch, &date[..4])?;
    let prior = req_obj(batch, "prior")?;
    if req_str(prior, "period_month")? != month {
        return Err(PackErr::invalid(
            "expected cash-year and cash-month accumulators",
        ));
    }
    let names = [
        req_str(p.row, "main_group")?,
        req_str(p.row, "north_group")?,
        req_str(p.row, "dividend_group")?,
    ];
    let climate_code = req_str(p.row, "climate_income_code")?;
    let cash_bases = req_obj(batch, "cash_bases")?;
    let mut cash = [0; 3];
    for key in cash_bases.keys() {
        let group = if key == climate_code { names[1] } else { key };
        let idx = names
            .iter()
            .position(|name| *name == group)
            .ok_or_else(|| PackErr::invalid("unknown cash base group"))?;
        cash[idx] = checked_gl_i64(
            i128::from(cash[idx]) + i128::from(p.amount(cash_bases, key)?),
            "cash base",
        )?;
    }
    let [main, north, dividend] =
        core::array::from_fn(|i| Group::load(&p, names[i], cash[i], prior));
    let groups = [main?, north?, dividend?];
    let mut remaining = child_entitlement(&p, req_i64(batch, "children")?, groups[0].gross)?;
    let half = if i64::from(day) <= attr_i64(p.row, "window_split_day")? {
        "early"
    } else {
        "late"
    };
    let windows = req_obj(p.catalog, "payroll_ens_windows")?;
    let window = req_obj(windows, &format!("{month}-{half}"))?;
    let code = req_str(window, "code")?;
    let notification = req_str(window, "notification_due")?;
    let payment = req_str(window, "payment_due")?;
    parse_iso_date(notification)?;
    parse_iso_date(payment)?;
    let account = req_str(p.row, "pit_account")?;
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for group in groups {
        let entitlement = if group.name == names[2] {
            0
        } else {
            remaining.min(group.month_gross.max(0))
        };
        remaining -= entitlement;
        let change = entitlement - group.month_deducted;
        let net_before = group.gross_before - group.deducted_before;
        let net = checked_gl_i64(
            i128::from(group.gross - group.deducted_before - change),
            "net YTD",
        )?
        .max(0);
        let rows = req_obj(req_obj(p.catalog, "payroll_pit_steps")?, group.name)?;
        let JVal::Array(brackets) = encoded(rows, "brackets")? else {
            return Err(PackErr::invalid("invalid PIT brackets"));
        };
        if brackets.is_empty() {
            return Err(PackErr::invalid("empty PIT schedule"));
        }
        let mut upper = i64::MAX;
        for (i, bracket) in brackets.iter().enumerate().rev() {
            let rule = as_obj(bracket, "PIT bracket")?;
            let lower = p.amount(rule, "lower_bound")?;
            let kbk = req_str(rule, "kbk")?;
            if lower < 0
                || lower >= upper
                || (i == 0 && lower != 0)
                || kbk.len() != 20
                || !kbk.bytes().all(|b| b.is_ascii_digit())
                || !seen.insert(alloc::string::String::from(kbk))
            {
                return Err(PackErr::invalid("invalid PIT bracket or duplicate KBK"));
            }
            let slice = |v: i64| v.clamp(lower, upper) - lower;
            let base = slice(net) - slice(net_before);
            let target = rate(slice(net), rule, RoundingMode::WholeUnitHalfUp)?;
            let previous = sparse_amount(&p, req_obj(prior, "calculated")?, kbk)?;
            let credit = sparse_amount(&p, req_obj(prior, "credit")?, kbk)?;
            if previous < 0 || credit < 0 {
                return Err(PackErr::invalid("negative prior tax or credit"));
            }
            let calculated = target - previous;
            let due = checked_gl_i64(i128::from(calculated - credit), "tax after credit")?;
            upper = lower;
            let deduction = if i == 0 { change } else { 0 };
            let gross = checked_gl_i64(i128::from(base + deduction), "gross movement")?;
            if deduction != 0 {
                out.push(make_delta(
                    "PIT_DEDUCTION",
                    deduction,
                    0,
                    account,
                    None,
                    jcs_obj(&[
                        ("entitlement_month", string(month)),
                        ("base_group", string(group.name)),
                        ("kbk", string(kbk)),
                        ("deduction", p.money(deduction)),
                    ]),
                ));
            }
            if gross == 0 && base == 0 && calculated == 0 {
                continue;
            }
            let metadata = jcs_obj(&[
                ("cash_date", string(date)),
                ("base_group", string(group.name)),
                ("kbk", string(kbk)),
                ("gross_base", p.money(gross)),
                ("net_base", p.money(base)),
                ("calculated", p.money(calculated)),
                ("credit", p.money((-due).max(0))),
                ("withheld", p.money(due.max(0))),
                ("ens_window", string(code)),
                ("notification_due", string(notification)),
                ("payment_due", string(payment)),
            ]);
            out.push(make_delta(
                "TAX_WITHHELD",
                base,
                due.max(0),
                account,
                None,
                metadata,
            ));
        }
    }
    Ok(out)
}
