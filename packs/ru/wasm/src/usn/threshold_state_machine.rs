//! Effective-dated turnover decisions from confirmed cash facts and the active pack.
use super::{Context, attr, date_parts, delta};
use crate::json::{JObj, JVal, jcs_obj, req_bool, req_i64, req_obj, req_str};
use crate::math::{PackErr, checked_gl_i64};
use crate::vat::DeltaOut;
use alloc::{format, vec, vec::Vec};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Exempt,
    Five,
    Seven,
    General,
    Osno,
}

impl Mode {
    fn parse(name: &str) -> Result<Self, PackErr> {
        match name {
            "EXEMPT_145" => Ok(Self::Exempt),
            "USN_VAT_5" => Ok(Self::Five),
            "USN_VAT_7" => Ok(Self::Seven),
            "GENERAL_22" => Ok(Self::General),
            _ => Err(PackErr::invalid("unknown filing mode")),
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Exempt => "EXEMPT_145",
            Self::Five => "USN_VAT_5",
            Self::Seven => "USN_VAT_7",
            Self::General => "GENERAL_22",
            Self::Osno => "OSNO",
        }
    }
    fn special(self) -> bool {
        matches!(self, Self::Five | Self::Seven)
    }
}

struct Limits {
    exempt: i64,
    five: i64,
    hard: i64,
    assets: i64,
    employees: i64,
}

impl Limits {
    fn load(ctx: &Context<'_>, row: &JObj) -> Result<Self, PackErr> {
        let num = attr(row, "deflator_num")?;
        let den = attr(row, "deflator_den")?;
        if num <= 0 || den <= 0 {
            return Err(PackErr::invalid("missing annual deflator"));
        }
        let indexed = |key| ctx.share(attr(ctx.policy, key)?, num, den);
        Ok(Self {
            exempt: attr(row, "exemption_minor")?,
            five: indexed("five_base_minor")?,
            hard: indexed("hard_base_minor")?,
            assets: indexed("asset_base_minor")?,
            employees: attr(ctx.policy, "headcount_limit")?,
        })
    }
}

fn proof(ctx: &Context<'_>, batch: &JObj, key: &str) -> Result<Option<i64>, PackErr> {
    match batch.get(key) {
        None | Some(JVal::Null) => Ok(None),
        _ => ctx.money(batch, key).map(Some),
    }
}

fn lock(ctx: &Context<'_>, batch: &JObj, month: u8, day: u8) -> Result<(), PackErr> {
    let count = req_i64(batch, "completed_special_quarters")?;
    let first = req_bool(batch, "first_special_election")? && !req_bool(batch, "exit_window_used")?;
    if day == 1
        && (month - 1).is_multiple_of(3)
        && count > 0
        && (count >= attr(ctx.policy, "lock_quarters")?
            || (first && count <= attr(ctx.policy, "first_exit_quarters")?))
    {
        return Ok(());
    }
    Err(PackErr::new(
        "aifina.tax.usn_special_vat_lock_12q",
        "special VAT election is locked",
        "Check the completed quarters and first-election window",
    ))
}

pub(super) fn run(batch: &JObj, ctx: &Context<'_>) -> Result<Vec<DeltaOut>, PackErr> {
    let date = req_str(batch, "event_date")?;
    let (year, month, day) = date_parts(date)?;
    let annual = ctx.year(year)?;
    let limits = Limits::load(ctx, annual)?;
    let current = Mode::parse(req_str(batch, "current_vat_mode")?)?;
    let choice = Mode::parse(req_str(batch, "chosen_vat_mode")?)?;
    let onboarding = match req_str(batch, "operation")? {
        "ONBOARD" => true,
        "ASSESS" => false,
        _ => return Err(PackErr::invalid("unknown threshold operation")),
    };
    let prior = proof(ctx, batch, "prior_year_income")?;
    let ytd = proof(ctx, batch, "ytd_before_receipt")?;
    if !onboarding && ytd.is_none() {
        return Err(PackErr::invalid("assessment requires confirmed YTD"));
    }
    let gross = ctx.money(batch, "cash_receipt")?;
    let rule = req_obj(req_obj(ctx.catalog, "usn_vat_mode")?, current.name())?;
    let vat = ctx.share(gross, attr(rule, "rate_num")?, attr(rule, "rate_den")?)?;
    let net = checked_gl_i64(i128::from(gross) - i128::from(vat), "net receipt")?;
    let income = checked_gl_i64(i128::from(ytd.unwrap_or(0)) + i128::from(net), "net YTD")?;
    let employees = req_i64(batch, "headcount")?;
    let assets = ctx.money(batch, "residual_assets")?;
    if employees < 0 || assets < 0 || (onboarding && gross != 0) {
        return Err(PackErr::invalid("invalid threshold facts"));
    }
    let prior_income = prior.unwrap_or(0);
    let lost = income > limits.hard
        || (onboarding && prior_income > attr(annual, "prior_hard_minor")?)
        || assets > limits.assets
        || employees > limits.employees;
    let above = income > limits.exempt || prior_income > attr(annual, "prior_exemption_minor")?;
    let tier = if income > limits.five || prior_income > attr(annual, "prior_five_minor")? {
        Mode::Seven
    } else {
        Mode::Five
    };
    let next = if lost {
        Mode::Osno
    } else if onboarding && !above && choice != Mode::Exempt {
        return Err(PackErr::new(
            "aifina.tax.usn_vat_exemption_automatic_below_threshold",
            "a confirmed exemption threshold breach is required",
            "Supply prior-year or current-year net cash evidence",
        ));
    } else if onboarding {
        if above && !(choice == tier || choice == Mode::General) {
            return Err(PackErr::invalid(
                "election does not match the confirmed turnover band",
            ));
        }
        choice
    } else if current.special() && choice == Mode::General {
        lock(ctx, batch, month, day)?;
        Mode::General
    } else if current == Mode::Exempt && above {
        if choice == Mode::General {
            Mode::General
        } else if choice.special() {
            tier
        } else {
            return Err(PackErr::invalid(
                "VAT election required at exemption breach",
            ));
        }
    } else if current == Mode::Five && income > limits.five {
        Mode::Seven
    } else {
        current
    };
    let effective = if lost {
        format!("{year:04}-{month:02}-01")
    } else if onboarding || current == next || (current.special() && next == Mode::General) {
        date.into()
    } else if month == 12 {
        format!("{:04}-01-01", year + 1)
    } else {
        format!("{year:04}-{:02}-01", month + 1)
    };
    let credit = req_str(
        req_obj(req_obj(ctx.catalog, "usn_vat_mode")?, next.name())?,
        "deduction_mode",
    )?;
    Ok(vec![delta(
        "TURNOVER_BASIS",
        net,
        vat,
        jcs_obj(&[
            ("net_receipt", ctx.wire(net)),
            ("ytd_income_ex_vat", ctx.wire(income)),
            ("vat_mode", JVal::Str(next.name().into())),
            ("deduction_mode", JVal::Str(credit.into())),
            ("effective_from", JVal::Str(effective)),
            ("lost_usn", JVal::Bool(lost)),
            (
                "regime_cut",
                JVal::Bool(
                    current != next
                        && matches!(next, Mode::General | Mode::Osno)
                        && current != Mode::General,
                ),
            ),
        ]),
    )])
}
