//! Multi-country `FiscalCalendar` and flexible `AccountingPeriod(start, end, kind)`.
//!
//! Eliminates hardcoded Jan-1..Dec-31 year/quarter assumptions so jurisdictions with arbitrary
//! fiscal years, 6–18 month first Corporate Tax periods (e.g. Art. 57 Law 47/2022), adjustment
//! periods, and distinct entity civil timezones operate natively.

use aifina_core::{BusinessDate, PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

use super::invalid;

/// Minimum span in months for a short/long first fiscal period (6 months).
pub const MIN_FIRST_PERIOD_MONTHS: u32 = 6;
/// Maximum span in months for a short/long first fiscal period (18 months).
pub const MAX_FIRST_PERIOD_MONTHS: u32 = 18;

/// Kind of accounting period inside a [`FiscalCalendar`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AccountingPeriodKind {
    /// Standard operational accounting period (month, quarter, or custom span).
    Regular,
    /// Opening-balance period (zero operational days or first day of fiscal year).
    Opening,
    /// Post-close adjustment period (e.g. Period 13 audit / consolidation adjustments).
    Adjustment,
    /// Year-end closing period.
    Closing,
    /// First tax/fiscal period of a newly incorporated entity (6..=18 months).
    ShortOrLongFirst,
}

impl AccountingPeriodKind {
    /// Canonical SQL enum token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Regular => "REGULAR",
            Self::Opening => "OPENING",
            Self::Adjustment => "ADJUSTMENT",
            Self::Closing => "CLOSING",
            Self::ShortOrLongFirst => "SHORT_OR_LONG_FIRST",
        }
    }

    /// True when periods of this kind partition operational civil dates without overlap.
    #[must_use]
    pub const fn is_operational(self) -> bool {
        matches!(self, Self::Regular | Self::ShortOrLongFirst)
    }
}

/// Single accounting period bounded by inclusive civil dates `[start, end]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountingPeriod {
    /// Stable period identifier (`per_...`).
    pub id: PrefixedUlid,
    /// Fiscal year label (e.g. `"FY2026"`, `"FY2026-27"`).
    pub fiscal_year_label: String,
    /// Human/machine period label (e.g. `"2026-04"`, `"FY2026-FIRST"`).
    pub period_label: String,
    /// Inclusive period start date in the entity's civil timezone.
    pub start: BusinessDate,
    /// Inclusive period end date in the entity's civil timezone.
    pub end: BusinessDate,
    /// Period classification.
    pub kind: AccountingPeriodKind,
}

impl AccountingPeriod {
    /// Validates date ordering, non-empty labels, and 6..=18 month bounds for `ShortOrLongFirst`.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        if self.fiscal_year_label.trim().is_empty()
            || self.period_label.trim().is_empty()
            || self.end < self.start
        {
            return Err(invalid(
                "invalid accounting period label or end < start date",
            ));
        }
        if self.kind == AccountingPeriodKind::ShortOrLongFirst {
            let months = approximate_inclusive_months(self.start, self.end);
            if !(MIN_FIRST_PERIOD_MONTHS..=MAX_FIRST_PERIOD_MONTHS).contains(&months) {
                return Err(invalid(format!(
                    "ShortOrLongFirst period span ({months} months) must be within 6..=18 months"
                )));
            }
        }
        Ok(())
    }

    /// Returns `true` if `date` falls within `[start, end]`.
    #[must_use]
    pub fn contains(&self, date: BusinessDate) -> bool {
        date >= self.start && date <= self.end
    }
}

/// Entity-scoped fiscal calendar decoupled from calendar-year assumptions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FiscalCalendar {
    /// Calendar identifier (`cal_...`).
    pub id: PrefixedUlid,
    /// Stable calendar code (e.g. `"FY_APR_MAR"`, `"STANDARD_JAN_DEC"`).
    pub code: String,
    /// Entity IANA timezone governing civil-date cutoffs (e.g. `"Asia/Dubai"`, `"Asia/Almaty"`).
    pub entity_timezone: String,
    /// Fiscal year start month (`1..=12`).
    pub fy_start_month: u8,
    /// Fiscal year start day (`1..=31`).
    pub fy_start_day: u8,
    /// Ordered periods belonging to this calendar.
    pub periods: Vec<AccountingPeriod>,
}

impl FiscalCalendar {
    /// Validates calendar metadata, timezone syntax, and non-overlapping operational periods.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        let tz_ok = !self.entity_timezone.is_empty()
            && self.entity_timezone.len() <= 64
            && !self.entity_timezone.starts_with('/')
            && !self.entity_timezone.ends_with('/')
            && !self.entity_timezone.contains("//")
            && self
                .entity_timezone
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'));
        if self.code.trim().is_empty()
            || !tz_ok
            || !(1..=12).contains(&self.fy_start_month)
            || !(1..=31).contains(&self.fy_start_day)
        {
            return Err(invalid("invalid fiscal calendar metadata or timezone"));
        }
        for period in &self.periods {
            period.validate()?;
        }
        let operational: Vec<&AccountingPeriod> = self
            .periods
            .iter()
            .filter(|p| p.kind.is_operational())
            .collect();
        for (idx, left) in operational.iter().enumerate() {
            for right in &operational[idx + 1..] {
                if left.start <= right.end && right.start <= left.end {
                    return Err(invalid(format!(
                        "overlapping operational accounting periods `{}` and `{}`",
                        left.period_label, right.period_label
                    )));
                }
            }
        }
        Ok(())
    }

    /// Resolves the operational [`AccountingPeriod`] covering civil `date` (if any).
    #[must_use]
    pub fn resolve_operational_period(&self, date: BusinessDate) -> Option<&AccountingPeriod> {
        self.periods
            .iter()
            .find(|p| p.kind.is_operational() && p.contains(date))
    }
}

fn approximate_inclusive_months(start: BusinessDate, end: BusinessDate) -> u32 {
    let s = start.inner();
    let e = end.inner();
    let y_diff = i32::from(e.year()) - i32::from(s.year());
    let m_diff = i32::from(e.month()) - i32::from(s.month());
    let raw = y_diff * 12 + m_diff + i32::from(e.day() >= s.day());
    u32::try_from(raw.max(0)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(pfx: &str) -> Result<PrefixedUlid, ProblemDetails> {
        PrefixedUlid::generate(pfx).map_err(|_| invalid("id"))
    }

    fn date(s: &str) -> Result<BusinessDate, ProblemDetails> {
        BusinessDate::parse(s).map_err(|_| invalid("date"))
    }

    #[test]
    fn supports_non_calendar_fiscal_years_and_15_month_first_ct_period()
    -> Result<(), ProblemDetails> {
        let first_ct = AccountingPeriod {
            id: id("per")?,
            fiscal_year_label: "FY2026-27".to_owned(),
            period_label: "FY2026-27-FIRST".to_owned(),
            start: date("2026-04-01")?,
            end: date("2027-06-30")?,
            kind: AccountingPeriodKind::ShortOrLongFirst,
        };
        let next_reg = AccountingPeriod {
            id: id("per")?,
            fiscal_year_label: "FY2027-28".to_owned(),
            period_label: "2027-07".to_owned(),
            start: date("2027-07-01")?,
            end: date("2027-07-31")?,
            kind: AccountingPeriodKind::Regular,
        };
        let adj = AccountingPeriod {
            id: id("per")?,
            fiscal_year_label: "FY2026-27".to_owned(),
            period_label: "FY2026-27-ADJ".to_owned(),
            start: date("2027-06-30")?,
            end: date("2027-06-30")?,
            kind: AccountingPeriodKind::Adjustment,
        };
        let cal = FiscalCalendar {
            id: id("cal")?,
            code: "FY_APR_JUN_FIRST".to_owned(),
            entity_timezone: "Asia/Dubai".to_owned(),
            fy_start_month: 4,
            fy_start_day: 1,
            periods: vec![first_ct, next_reg, adj],
        };
        cal.validate()?;
        assert_eq!(
            cal.resolve_operational_period(date("2027-01-15")?)
                .map(|p| p.period_label.as_str()),
            Some("FY2026-27-FIRST")
        );
        assert_eq!(
            cal.resolve_operational_period(date("2027-07-10")?)
                .map(|p| p.period_label.as_str()),
            Some("2027-07")
        );

        // Reject > 18 month ShortOrLongFirst period
        let too_long = AccountingPeriod {
            id: id("per")?,
            fiscal_year_label: "FY2026-28".to_owned(),
            period_label: "TOO_LONG".to_owned(),
            start: date("2026-01-01")?,
            end: date("2027-09-30")?,
            kind: AccountingPeriodKind::ShortOrLongFirst,
        };
        assert!(too_long.validate().is_err());

        // Reject overlapping operational periods
        let mut bad_cal = cal;
        bad_cal.periods.push(AccountingPeriod {
            id: id("per")?,
            fiscal_year_label: "FY2027-28".to_owned(),
            period_label: "OVERLAP".to_owned(),
            start: date("2027-07-15")?,
            end: date("2027-08-15")?,
            kind: AccountingPeriodKind::Regular,
        });
        assert!(bad_cal.validate().is_err());
        Ok(())
    }
}
