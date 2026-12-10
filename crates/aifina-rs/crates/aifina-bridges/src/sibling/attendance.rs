//! Sibling payroll attendance input and privacy-preserving normalization.
use super::{deal::invalid, uuid_v7};
use aifina_core::{
    BusinessDate, CurrencyCode, ProblemDetails, WireMoney, jcs_sha256_hex, scan_json_strict,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

mod revision;
pub use revision::*;
#[cfg(test)]
mod smoke;

/// Signed event name.
pub const EVENT: &str = "attendance.payroll_batch.v1";

/// Revision streams are independent for each of these scopes.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum HalfMonthScope {
    /// Days one through fifteen inclusive.
    #[serde(rename = "FIRST_HALF_1_15")]
    FirstHalf,
    /// Entire calendar month.
    #[serde(rename = "FULL_MONTH")]
    FullMonth,
}

/// The mode stays fixed over the lifetime of a stream.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Mode {
    /// Payroll calculated externally.
    SummaryGlPostings,
    /// Personal shifts for payroll calculation.
    #[serde(rename = "RAW_TIMESHEET_T13")]
    RawTimesheetT13,
}

/// A personal shift for the HR writer.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Shift {
    /// Source employment identity resolved on the work date.
    pub employment_ext_ref: String,
    /// Calendar date of the shift.
    pub work_date: BusinessDate,
    /// T-13 time classification.
    pub code: String,
    /// Hundredths of an hour.
    pub hours_scaled2: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SummaryLine {
    direction_ext_ref: String,
    contains_executive_secret: bool,
    headcount: i64,
    gross_minor: WireMoney,
    ndfl_minor: WireMoney,
    ins_unified_minor: WireMoney,
    ins_trauma_minor: WireMoney,
}

/// Four independently aggregated RUB amounts.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct PayrollAmounts {
    /// Accrued wages.
    pub gross: i64,
    /// Tax withheld upon confirmed payout.
    pub ndfl: i64,
    /// Unified insurance.
    pub unified: i64,
    /// Occupational injury insurance.
    pub trauma: i64,
}

impl PayrollAmounts {
    fn add(&mut self, line: &SummaryLine) -> Result<(), ProblemDetails> {
        for (sum, value) in [
            (&mut self.gross, line.gross_minor),
            (&mut self.ndfl, line.ndfl_minor),
            (&mut self.unified, line.ins_unified_minor),
            (&mut self.trauma, line.ins_trauma_minor),
        ] {
            let minor = value.minor_in(CurrencyCode::RUB).map_err(invalid)?;
            *sum = sum
                .checked_add(minor)
                .ok_or_else(|| invalid("payroll sum overflow"))?;
        }
        Ok(())
    }
}

/// Normalized summary keyed by source direction. None is the pooled org expense.
#[derive(Default, Debug)]
pub struct Summary {
    /// Cohorts after combining small and secret source lines.
    pub by_direction: BTreeMap<Option<String>, PayrollAmounts>,
    /// Checked batch totals, including unconfirmed withholding.
    pub total: PayrollAmounts,
}

/// Exactly one validated payload.
#[derive(Debug)]
pub enum Payload {
    /// Aggregated cash amounts, with sensitive source directions removed.
    Summary(Summary),
    /// Versioned personal shifts.
    Timesheet(Vec<Shift>),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireBatch {
    target_system: String,
    #[serde(rename = "batchId")]
    _batch_id: String,
    period_month: String,
    half_month_scope: HalfMonthScope,
    revision_no: i64,
    mode: Mode,
    payout_date: Option<BusinessDate>,
    summary_lines: Vec<SummaryLine>,
    employee_shifts: Vec<Shift>,
}

/// Signed identity captured before decoding or normalizing the payload.
pub struct AttendanceEnvelope {
    /// Source UUID, used for the first org-scoped inbox lookup.
    batch_id: Uuid,
    /// SHA-256 of the entire original JCS envelope.
    digest: String,
    raw: serde_json::Value,
}

impl AttendanceEnvelope {
    /// Source UUID used for the transaction's first lookup.
    pub fn batch_id(&self) -> Uuid {
        self.batch_id
    }
    /// Full-envelope SHA-256, persisted with the outcome.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Inspect strict I-JSON, preserving omitted fields in the digest.
    pub fn parse(bytes: &[u8]) -> Result<Self, ProblemDetails> {
        scan_json_strict(bytes).map_err(invalid)?;
        let raw: serde_json::Value = serde_json::from_slice(bytes).map_err(invalid)?;
        let id = raw["batchId"]
            .as_str()
            .ok_or_else(|| invalid("batchId required"))?;
        Ok(Self {
            batch_id: uuid_v7(id).map_err(|_| invalid("expected canonical UUIDv7"))?,
            digest: jcs_sha256_hex(&raw).map_err(invalid)?,
            raw,
        })
    }

    /// Validate a previously unseen envelope after looking up its UUID.
    pub fn decode(self) -> Result<AttendanceBatch, ProblemDetails> {
        let w: WireBatch =
            serde_json::from_value(self.raw).map_err(|_| invalid("invalid attendance fields"))?;
        let first = BusinessDate::parse(&format!("{}-01", w.period_month)).map_err(invalid)?;
        if w.target_system != "aifina" || w.revision_no < 1 {
            return Err(invalid("invalid attendance header"));
        }
        let end = match w.half_month_scope {
            HalfMonthScope::FirstHalf => 15,
            HalfMonthScope::FullMonth => first.inner().days_in_month(),
        };
        let period_end =
            BusinessDate::new(first.inner().year(), first.inner().month(), end).map_err(invalid)?;
        let payload = match w.mode {
            Mode::RawTimesheetT13
                if !w.employee_shifts.is_empty() && w.summary_lines.is_empty() =>
            {
                for shift in &w.employee_shifts {
                    if shift.employment_ext_ref.trim().is_empty()
                        || shift.hours_scaled2 < 0
                        || !(first..=period_end).contains(&shift.work_date)
                        || !matches!(
                            shift.code.as_str(),
                            "Я" | "Н" | "РВ" | "С" | "ОТ" | "Б" | "К" | "ДО" | "В"
                        )
                    {
                        return Err(invalid("invalid T-13 shift"));
                    }
                }
                Payload::Timesheet(w.employee_shifts)
            }
            Mode::SummaryGlPostings
                if !w.summary_lines.is_empty() && w.employee_shifts.is_empty() =>
            {
                let mut summary = Summary::default();
                for mut line in w.summary_lines {
                    if line.headcount < 1 || line.direction_ext_ref.trim().is_empty() {
                        return Err(invalid("invalid payroll cohort"));
                    }
                    summary.total.add(&line)?;
                    let direction = (line.headcount >= 3 && !line.contains_executive_secret)
                        .then(|| std::mem::take(&mut line.direction_ext_ref));
                    summary
                        .by_direction
                        .entry(direction)
                        .or_default()
                        .add(&line)?;
                }
                Payload::Summary(summary)
            }
            _ => {
                return Err(invalid(
                    "exactly the selected attendance array must be populated",
                ));
            }
        };
        Ok(AttendanceBatch {
            period_month: w.period_month,
            period_end,
            scope: w.half_month_scope,
            revision_no: w.revision_no,
            payout_date: w.payout_date,
            payload,
        })
    }
}

/// Domain inputs for applying an accepted revision.
#[derive(Debug)]
pub struct AttendanceBatch {
    /// Calendar month of the stream.
    pub period_month: String,
    /// Last day covered by this input.
    pub period_end: BusinessDate,
    /// Scope of this revision stream.
    pub scope: HalfMonthScope,
    /// Positive source revision.
    pub revision_no: i64,
    /// Confirmed payout date, when supplied.
    pub payout_date: Option<BusinessDate>,
    /// Validated inputs to the selected mode.
    pub payload: Payload,
}
