//! Calculate linked payroll register rows and leave/reserve effects from verified facts.
use crate::domain::displacement::{attr, group, rounding};
use crate::domain::{average_earnings::*, invalid};
pub use crate::domain::{
    average_earnings::{EarningsMonth, EarningsPart},
    employer_benefit::SickCase,
    leave_year::{LeaveMovement, WorkingYear},
    vacation_reserve::ReserveBasis,
};
use aifina_core::{CurrencyCode, DateRange, JournalEntryId, Money, PrefixedUlid};
use aifina_ports::ports::payroll::{
    HrEmploymentRecord, PayCalcRegisterRecord, adjustment::CatalogAttributes,
};
use aifina_sdk::aifina_sdk_accounting::domain::month_close::inputs::VacationReserveInput;

#[cfg(test)]
mod smoke;

/// Order or closed case from the admitted transaction.
pub enum Event {
    /// Paid vacation days and active working year.
    Vacation(u16, WorkingYear),
    /// Unused (or advanced) leave on dismissal.
    Compensation(WorkingYear),
    /// Scheduled days or hours payable during travel.
    Travel(u32),
    /// Period schedule under the former rules, annual schedule under the replacement.
    Severance(u32, u32),
    /// Employer-funded days of a closed medical certificate.
    Sickness(SickCase),
}
/// Verified contract, event interval and complete economic-month projection.
pub struct Snapshot<'a, Posting = &'a JournalEntryId> {
    /// Order/case identity and the common entry, if the writer has already sealed it.
    pub source: (&'a PrefixedUlid, Posting),
    /// Contract that owns all historical earnings.
    pub employment: &'a HrEmploymentRecord,
    /// Inclusive event dates, with the first date selecting the applicable rules.
    pub period: DateRange,
    /// Functional currency of this organization.
    pub currency: CurrencyCode,
    /// Earnings history ending before the event month.
    pub months: &'a [EarningsMonth],
    /// Verified business operation.
    pub event: Event,
    /// Optional reserve valuation at the same snapshot date.
    pub reserve: Option<ReserveBasis>,
}
/// Effects to persist atomically under one source and pack fingerprint.
pub struct EarningsPlan {
    /// Originating order or insurance case.
    pub source: PrefixedUlid,
    /// Installed, signed rule version.
    pub pack_digest: [u8; 32],
    /// Rounding rule selected from the effective edition.
    pub rounding: aifina_core::RoundingMode,
    /// Rounded daily (or hourly) earnings and resulting gross.
    pub amounts: (Money, Money),
    /// Main and statutory climate component, sharing one posting.
    pub rows: Vec<PayCalcRegisterRecord>,
    /// Working-year ledger movement, when applicable.
    pub leave: Option<LeaveMovement>,
    /// Current and target book/tax balances.
    pub reserve: Option<VacationReserveInput<Money>>,
    /// Insurance and injury contribution bases.
    pub contribution_bases: (Money, Money),
}
/// Plan the calculation using the applicable row of the signed catalog.
pub fn calculate<'a>(
    s: &Snapshot<'a, impl Copy + Into<Option<&'a JournalEntryId>>>,
    catalog: &CatalogAttributes,
    digest: [u8; 32],
) -> Result<EarningsPlan> {
    let date = s.period.start();
    let contract = s.employment;
    require(
        date >= contract.hired_on && contract.terminated_on.is_none_or(|d| date <= d),
        "event outside employment",
    )?;
    let editions = group(catalog, "average_editions")?;
    let (_, edition) = editions
        .range(..=date.to_string())
        .next_back()
        .ok_or_else(|| invalid("missing dated earnings edition"))?;
    let r = group(catalog, "earnings_rules")?
        .get(attr(edition, "policy")?)
        .ok_or_else(|| invalid("missing earnings policy"))?;
    let mode = rounding(r, "rounding")?;
    let days = number(r, "full_days_scaled")?;
    let h = history(s.months, date, s.currency, days, mode)?;
    let daily_leave = || scale(h.gross, 10000, h.days_scaled, mode);
    let money = |v| Money::new(v, s.currency).map_err(invalid);
    let mut leave = None;
    let (key, daily, total, time) = match &s.event {
        Event::Vacation(_, year) | Event::Compensation(year) => {
            let daily = daily_leave()?;
            let (mut movement, balance) = year.movement(date, r, mode)?;
            let (key, units) = if let Event::Vacation(days, _) = s.event {
                require(days > 0, "empty vacation")?;
                ("vacation", i64::from(days) * 1000)
            } else {
                if balance < 0 {
                    let advance = balance
                        .checked_neg()
                        .ok_or_else(|| invalid("leave overflow"))?;
                    movement.recovery = Some(year.recover(advance, money(daily)?, r, mode)?);
                }
                ("compensation", balance.max(0))
            };
            movement.used_milli = units;
            leave = Some(movement);
            (key, daily, scale(daily, units, 1000, mode)?, units)
        }
        Event::Travel(units) => {
            let daily = scale(h.gross, 1, h.work, mode)?;
            let units = i64::from(*units);
            require(units > 0, "empty travel schedule")?;
            ("travel", daily, scale(daily, units, 1, mode)?, units * 1000)
        }
        Event::Severance(period, annual) => {
            let daily = scale(h.gross, 1, h.work, mode)?;
            let (units, den) = match attr(edition, "severance")? {
                "annual" => (*annual, 12),
                "period" => (*period, 1),
                _ => return Err(invalid("unknown severance method")),
            };
            require(units > 0, "empty dismissal schedule")?;
            let gross = scale(daily, i64::from(units), den, mode)?;
            ("severance", daily, gross, 0)
        }
        Event::Sickness(case) => {
            let row = group(catalog, "employer_benefits")?
                .get(&date.inner().year().to_string())
                .ok_or_else(|| invalid("missing annual caps"))?;
            let (daily, total, days) = case.benefit(s.period, contract, s.currency, row)?;
            ("sickness", daily, total, days * 1000)
        }
    };
    // A minimum benefit can be payable with no historical gross to apportion.
    let climate = if total == 0 || h.gross == 0 || key == "severance" {
        0
    } else {
        scale(total, h.climate, h.gross, mode)?
    };
    let row =
        |code: &str, amount_minor, worked_days_milli, main| -> Result<PayCalcRegisterRecord> {
            let month = date.to_string()[..7].to_owned();
            let class = if worked_days_milli > 0 {
                "TIME_BASED"
            } else {
                "LUMP_SUM"
            };
            Ok(PayCalcRegisterRecord {
                id: PrefixedUlid::generate("pcr").map_err(invalid)?,
                person_id: contract.person_id.clone(),
                employment_id: contract.id.clone(),
                direction_id: Some(contract.direction_id.clone()),
                in_period_month: month.clone(),
                for_period_month: month,
                for_start_date: date,
                for_end_date: s.period.end(),
                component_class: class.into(),
                component_code: code.to_owned(),
                priority_band: attr(r, key)?.parse().map_err(invalid)?,
                pit_income_code: attr(r, code)?.into(),
                pit_base_group: attr(r, if main { "main_group" } else { "climate_group" })?.into(),
                is_retro_delta: false,
                retro_reason: None,
                is_superseded: false,
                displaces_entry_id: None,
                worked_days_milli,
                amount_minor,
                is_sensitive_entry: true,
                source_import_key: None,
                source_import_digest: None,
                posted_entry_id: s.source.1.into().cloned(),
            })
        };
    let mut rows = Vec::new();
    if total > 0 {
        rows.push(row(&format!("{key}_code"), total - climate, time, true)?);
    }
    if climate > 0 {
        rows.push(row("climate_code", climate, 0, false)?);
    }
    let reserve = s
        .reserve
        .as_ref()
        .map(|b| b.targets(money(daily_leave()?)?, mode))
        .transpose()?;
    let basis = money(if key == "sickness" { 0 } else { total })?;
    Ok(EarningsPlan {
        source: s.source.0.clone(),
        pack_digest: digest,
        rounding: mode,
        amounts: (money(daily)?, money(total)?),
        rows,
        leave,
        reserve,
        contribution_bases: (basis, basis),
    })
}
