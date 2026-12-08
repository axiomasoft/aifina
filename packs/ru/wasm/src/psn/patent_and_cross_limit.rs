//! Patent tax system (`PSN 6%` PVD) and asymmetric `USN + PSN` cross-limit engine (`20M -> 15M -> 10M`).
//!
//! Zero floats, zero I/O, zero hardcoded statutory tax literals.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{JVal, as_obj, jcs_obj, opt_str, parse_json, req_i64, req_obj, req_str};
use crate::math::PackErr;
use crate::osno::{
    add_i64, attr_i64, civil_from_days, coa_role, days_from_civil, days_in_year, make_delta,
    money_field, mul_div, mul_div2, opt_i64, opt_money_field, parse_iso_date, policy_obj,
    policy_rm, sub_i64, wire_money,
};
use crate::vat::DeltaOut;

fn is_short_patent(start: (i64, u8, u8), end: (i64, u8, u8), max_months: i64) -> bool {
    let total_months = (end.0 - start.0) * 12 + i64::from(end.1) - i64::from(start.1);
    if total_months < max_months {
        return true;
    }
    if total_months > max_months {
        return false;
    }
    end.2 < start.2
}

/// Evaluates `RU_PSN_CROSS_LIMIT`: day-prorated patent tax, `1/3 + 2/3` payment split,
/// prior-year issuance eligibility gate, and in-year `LOST_RIGHT_RETRO_USN` transition with credit.
pub fn run_psn_cross_limit(snapshot: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let root_val = parse_json(snapshot)?;
    let batch = as_obj(&root_val, "batch")?;
    let catalog = req_obj(batch, "catalog_attrs")?;
    let policy = policy_obj(batch, "psn")?;
    let ccy = req_str(policy, "currency")?;
    let rm = policy_rm(policy, "rounding_mode")?;

    let tax_year = req_i64(batch, "tax_year")?;
    let cap_entry = req_obj(req_obj(catalog, "psn_cross_cap")?, &tax_year.to_string())?;
    let cap_minor = attr_i64(cap_entry, "cap_minor")?;
    let prior_cap_minor = attr_i64(cap_entry, "prior_year_cap_minor")?;

    let valid_from = req_str(batch, "valid_from")?;
    let valid_to = req_str(batch, "valid_to")?;
    let start = parse_iso_date(valid_from)?;
    let end = parse_iso_date(valid_to)?;
    let start_day = days_from_civil(start.0, start.1, start.2);
    let end_day = days_from_civil(end.0, end.1, end.2);
    if end_day < start_day {
        return Err(PackErr::invalid("patent valid_to must be >= valid_from"));
    }
    let patent_days = end_day - start_day + 1;
    let year_days = days_in_year(tax_year);

    let pvd = money_field(batch, "potential_annual_income", ccy)?;
    let prior_combined = opt_money_field(batch, "prior_year_combined_income", ccy)?;
    let usn_ytd = opt_money_field(batch, "usn_cash_ytd", ccy)?;
    let psn_ytd = opt_money_field(batch, "psn_cash_ytd", ccy)?;
    let paid_patent = opt_money_field(batch, "paid_patent", ccy)?;
    let ins_reduction = opt_money_field(batch, "insurance_reduction", ccy)?;
    let headcount = opt_i64(batch, "headcount", 0)?;
    if pvd < 0
        || prior_combined < 0
        || usn_ytd < 0
        || psn_ytd < 0
        || paid_patent < 0
        || ins_reduction < 0
        || headcount < 0
    {
        return Err(PackErr::invalid("PSN inputs must be non-negative"));
    }

    // Art. 346.45 p. 6 NK RF: prior-year combined income check blocks issuing a patent for tax_year.
    if prior_combined > prior_cap_minor {
        return Err(PackErr::new(
            "aifina.tax.psn_cross_limit_breached",
            format!("prior-year combined income exceeds PSN issuance cap for {tax_year}"),
            "Issuance of a PSN patent is forbidden under Art. 346.45 p. 6 NK RF",
        ));
    }

    let patent_tax = mul_div2(
        pvd,
        attr_i64(policy, "rate_num")?,
        patent_days,
        attr_i64(policy, "rate_den")?,
        year_days,
        rm,
        "patent_tax",
    )?;

    let (pay_1, pay_1_due, pay_2, pay_2_due) =
        if is_short_patent(start, end, attr_i64(policy, "short_patent_max_months")?) {
            (patent_tax, valid_to.to_string(), 0_i64, JVal::Null)
        } else {
            let p1 = mul_div(
                patent_tax,
                attr_i64(policy, "first_installment_num")?,
                attr_i64(policy, "first_installment_den")?,
                rm,
                "patent_pay_1",
            )?;
            let p2 = sub_i64(patent_tax, p1, "patent_pay_2")?;
            let d1 = civil_from_days(
                (start_day + attr_i64(policy, "first_installment_days")? - 1).min(end_day),
            );
            (p1, d1, p2, JVal::Str(valid_to.into()))
        };

    let combined = add_i64(usn_ytd, psn_ytd, "combined_income")?;
    let max_headcount = attr_i64(policy, "max_headcount")?;
    let operation = opt_str(batch, "operation")?.unwrap_or("EVAL_CROSS_LIMIT");
    if !matches!(operation, "ISSUE_CHECK" | "EVAL_CROSS_LIMIT") {
        return Err(PackErr::invalid(format!(
            "unknown PSN operation `{operation}`"
        )));
    }

    let lost_right = combined > cap_minor || headcount > max_headcount;
    let status = if lost_right {
        "LOST_RIGHT_RETRO_USN"
    } else {
        "ACTIVE"
    };
    let acc_psn = coa_role(batch, "psn_payable")?;

    let net_patent_due = (patent_tax - ins_reduction).max(0);
    let (entry_kind, delta_base, delta_tax, tag) = if lost_right {
        ("TURNOVER_BASIS", psn_ytd, paid_patent, "RU:PSN:RETRO_USN")
    } else {
        (
            "TREASURY_LIABILITY",
            pvd,
            net_patent_due,
            "RU:PSN:PATENT6:TAX",
        )
    };

    let (reclass, credit, retro_ev, retro_from) = if lost_right {
        (
            psn_ytd,
            paid_patent,
            JVal::Str("PATENT_START".into()),
            JVal::Str(valid_from.into()),
        )
    } else {
        (0, 0, JVal::Null, JVal::Null)
    };
    Ok(vec![make_delta(
        entry_kind,
        delta_base,
        delta_tax,
        acc_psn,
        Some(tag),
        jcs_obj(&[
            ("calculated_patent_tax", wire_money(patent_tax, ccy)),
            ("combined_income", wire_money(combined, ccy)),
            ("credit_paid_patent", wire_money(credit, ccy)),
            ("cross_cap", wire_money(cap_minor, ccy)),
            ("days_in_year", JVal::Int(year_days)),
            ("insurance_reduction", wire_money(ins_reduction, ccy)),
            ("net_patent_due", wire_money(net_patent_due, ccy)),
            ("operation", JVal::Str(operation.into())),
            ("patent_days", JVal::Int(patent_days)),
            ("pay_1", wire_money(pay_1, ccy)),
            ("pay_1_due_on", JVal::Str(pay_1_due)),
            ("pay_2", wire_money(pay_2, ccy)),
            ("pay_2_due_on", pay_2_due),
            ("reclassified_patent_income", wire_money(reclass, ccy)),
            ("retro_basis_event", retro_ev),
            ("retro_from", retro_from),
            ("status", JVal::Str(status.into())),
            ("tax_year", JVal::Int(tax_year)),
        ]),
    )])
}
