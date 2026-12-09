//! Pure `M1 HR Lite` domain: employment validation, EFS-1 deadlines, blind index & dual-slot vault,
//! NPD 24-month ban & receipt verification, salary proration, and `StickyPayrollRouter` privacy.

use std::collections::{BTreeMap, BTreeSet};

use aifina_authz::{PayrollAccrualInput, PayrollPostingBucket, StickyPayrollRouter};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, OrgId, OrgTimeZone, PrefixedUlid, ProblemDetails,
    RationalRate, RoundingMode, apply_rational_rate,
};
use aifina_org::pii_vault::{
    AadContextParts, BlindIndexFieldKind, PiiEnvelopeCrypto, compute_blind_index_hmac,
};
use aifina_ports::ports::payroll::{FiscalYearPayrollRow, HrEmploymentRecord};
use serde::{Deserialize, Serialize};

use crate::ports::VerifiedNpdReceiptRecord;

/// Constructs a typed [`ProblemDetails`] with explicit HTTP status.
#[must_use]
pub fn payroll_err(code: &str, detail: impl Into<String>, status: u16) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.into()).with_status(status)
}

/// Validates employment kind, FTE bps (`0..=10000`), and date ordering.
pub fn validate_employment_fields(
    kind: &str,
    fte_bps: i64,
    hired_on: BusinessDate,
    terminated_on: Option<BusinessDate>,
) -> Result<(), ProblemDetails> {
    let ok_kind = matches!(
        kind,
        "PRIMARY_TD"
            | "INTERNAL_CONCURRENT"
            | "EXTERNAL_CONCURRENT"
            | "GPH_SERVICE"
            | "NPD_SELF_EMPLOYED"
            | "EIO_NO_CONTRACT"
    );
    if !ok_kind {
        return Err(payroll_err(
            "aifina.payroll.invalid_employment_kind",
            format!("bad `{kind}`"),
            422,
        ));
    }
    if !(0..=10_000).contains(&fte_bps) {
        return Err(payroll_err(
            "aifina.payroll.invalid_fte",
            "fte must be 0..=10000",
            422,
        ));
    }
    if let Some(t) = terminated_on
        && t.inner() < hired_on.inner()
    {
        return Err(payroll_err(
            "aifina.payroll.invalid_dates",
            "terminated_on < hired_on",
            422,
        ));
    }
    Ok(())
}

/// Computes statutory EFS-1 deadline epoch ms (rejecting abolished codes `ДИСТ`/`НДОМ`).
///
/// The deadline day ends at `23:59:59` in the organisation's own time zone `tz`, so the
/// returned UTC instant differs per region.
pub fn compute_efs1_deadline_ms(
    event_code: &str,
    event_date: BusinessDate,
    non_working: &[BusinessDate],
    tz: &OrgTimeZone,
) -> Result<i64, ProblemDetails> {
    if matches!(event_code, "ДИСТ" | "НДОМ") {
        return Err(payroll_err(
            "aifina.payroll.abolished_efs1_code",
            "abolished EFS-1 code",
            422,
        ));
    }
    let nw: BTreeSet<BusinessDate> = non_working.iter().copied().collect();
    let deadline = match event_code {
        "HIRE" | "TERMINATION" | "SUSPEND" | "RESUME" | "GPH_START" | "GPH_END" => {
            let mut cur = event_date.inner();
            loop {
                cur = cur
                    .tomorrow()
                    .map_err(|e| payroll_err("aifina.payroll.date_overflow", e.to_string(), 500))?;
                let bd = BusinessDate::new(cur.year(), cur.month(), cur.day())
                    .map_err(|e| payroll_err("aifina.payroll.date_overflow", e.to_string(), 500))?;
                if cur.weekday().to_monday_one_offset() < 6 && !nw.contains(&bd) {
                    break bd;
                }
            }
        }
        "TRANSFER" | "ETK_CHOICE" => {
            let d = event_date.inner();
            let (ny, nm) = if d.month() == 12 {
                (d.year() + 1, 1)
            } else {
                (d.year(), d.month() + 1)
            };
            let mut cur = BusinessDate::new(ny, nm, 25)
                .map_err(|e| payroll_err("aifina.payroll.date_overflow", e.to_string(), 500))?
                .inner();
            loop {
                let bd = BusinessDate::new(cur.year(), cur.month(), cur.day())
                    .map_err(|e| payroll_err("aifina.payroll.date_overflow", e.to_string(), 500))?;
                if cur.weekday().to_monday_one_offset() < 6 && !nw.contains(&bd) {
                    break bd;
                }
                cur = cur
                    .tomorrow()
                    .map_err(|e| payroll_err("aifina.payroll.date_overflow", e.to_string(), 500))?;
            }
        }
        other => {
            return Err(payroll_err(
                "aifina.payroll.invalid_efs1_code",
                format!("bad `{other}`"),
                422,
            ));
        }
    };
    tz.end_of_day_utc_ms(deadline)
        .map_err(|e| payroll_err("aifina.payroll.date_overflow", e.to_string(), 500))
}

/// Computes tenant-scoped 64-hex blind index (`HMAC-SHA256`) of SNILS or FL INN.
pub fn tenant_blind_index(
    org_id: &OrgId,
    bik_master: &[u8; 32],
    kind: BlindIndexFieldKind,
    raw: &str,
) -> Result<String, ProblemDetails> {
    const SALT: &[u8] = b"aifina.payroll.bik.salt.v1";
    let bik = PiiEnvelopeCrypto::derive_bik_org(org_id.as_str(), bik_master, 1, SALT)
        .map_err(|e| payroll_err("aifina.payroll.bik_failed", e.to_string(), 500))?;
    compute_blind_index_hmac(&bik, kind, raw)
        .map_err(|e| payroll_err("aifina.payroll.invalid_pii_identifier", e.to_string(), 422))
}

/// Encrypts operational and statutory 125-FZ archive PII under separate AEAD keys.
pub fn encrypt_dual_slot_pii(
    org_id: &OrgId,
    subject_id: &str,
    op_dek: &[u8; 32],
    stat_dek: &[u8; 32],
    op_pt: &[u8],
    stat_pt: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), ProblemDetails> {
    let enc = |dek: &[u8; 32], key_id: &str, pt: &[u8]| -> Result<Vec<u8>, ProblemDetails> {
        let aad = AadContextParts {
            org_id: org_id.as_str(),
            subject_id,
            key_id,
            schema_version: 1,
        };
        let (nonce, _, mut ct) = PiiEnvelopeCrypto::encrypt_payload(dek, &aad, pt)
            .map_err(|e| payroll_err("aifina.payroll.vault_encrypt_failed", e.to_string(), 500))?;
        let mut blob = Vec::with_capacity(nonce.len() + ct.len());
        blob.extend_from_slice(&nonce);
        blob.append(&mut ct);
        Ok(blob)
    };
    Ok((
        enc(op_dek, "operational", op_pt)?,
        enc(stat_dek, "statutory_125fz", stat_pt)?,
    ))
}

/// Pure FZ-422 Art. 6 §2(8) self-employed NPD gate (24 calendar months ban + verified receipt).
pub struct NpdSelfEmployedGate;

impl NpdSelfEmployedGate {
    /// Verifies eligibility across all labor contracts of `person_id` and validates stored
    /// `EgressPort`-verified FNS receipt confirmation against person, stored INN, period, and amount.
    #[expect(
        clippy::too_many_arguments,
        reason = "NPD gate validates contracts, person, stored INN, period bounds, amount/currency, and confirmation"
    )]
    pub fn check_payout(
        employments: &[HrEmploymentRecord],
        stored_person_inn_idx: &str,
        person_id: &PrefixedUlid,
        period_start: BusinessDate,
        period_end: BusinessDate,
        amount_minor: i64,
        currency: CurrencyCode,
        receipt: Option<&VerifiedNpdReceiptRecord>,
    ) -> Result<(), ProblemDetails> {
        if amount_minor <= 0 {
            return Err(payroll_err(
                "aifina.payroll.invalid_amount",
                "NPD payout must be > 0",
                422,
            ));
        }
        for e in employments {
            let is_td = matches!(
                e.employment_kind.as_str(),
                "PRIMARY_TD" | "INTERNAL_CONCURRENT" | "EXTERNAL_CONCURRENT"
            );
            if !is_td {
                continue;
            }
            match e.terminated_on {
                None => {
                    return Err(payroll_err(
                        "aifina.payroll.npd_former_employee_ban",
                        "ERR_NPD_24M_FORMER_EMPLOYEE_BAN: active employment contract",
                        409,
                    ));
                }
                Some(term) => {
                    let allow_on = add_24_months(term)?;
                    if period_end.inner() < allow_on.inner() {
                        let m = format!("ERR_NPD_24M_FORMER_EMPLOYEE_BAN: allowed from {allow_on}");
                        return Err(payroll_err(
                            "aifina.payroll.npd_former_employee_ban",
                            m,
                            409,
                        ));
                    }
                }
            }
        }
        let Some(r) = receipt else {
            return Err(payroll_err(
                "aifina.payroll.npd_receipt_required",
                "ERR_NPD_RECEIPT_REQUIRED",
                422,
            ));
        };
        if r.consumed_by_register_id.is_some() {
            return Err(payroll_err(
                "aifina.payroll.npd_receipt_already_consumed",
                "ERR_NPD_RECEIPT_ALREADY_CONSUMED",
                409,
            ));
        }
        let date_ok = r.issued_on.inner() >= period_start.inner()
            && r.issued_on.inner() <= period_end.inner();
        let valid = r.status == "VALID"
            && r.person_id == *person_id
            && r.payee_inn_blind_idx == stored_person_inn_idx
            && date_ok
            && r.amount_minor == amount_minor
            && r.currency == currency
            && r.proof_sha256.len() == 64;
        if !valid {
            return Err(payroll_err(
                "aifina.payroll.npd_receipt_invalid",
                "ERR_NPD_RECEIPT_INVALID",
                422,
            ));
        }
        Ok(())
    }
}

fn add_24_months(d: BusinessDate) -> Result<BusinessDate, ProblemDetails> {
    let j = d.inner();
    let ny = j.year() + 2;
    let first = BusinessDate::new(ny, j.month(), 1)
        .map_err(|e| payroll_err("aifina.payroll.date_overflow", e.to_string(), 500))?;
    let day = j.day().min(first.inner().days_in_month());
    BusinessDate::new(ny, j.month(), day)
        .map_err(|e| payroll_err("aifina.payroll.date_overflow", e.to_string(), 500))
}

/// Daily or hourly salary calculation input for `M1PayrollLiteCalculator` (L0 `Money` wire).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SalaryProrationInput {
    /// Monthly full-time base salary (`>= 0`, L0 `{ "minor": "...", "currency": "..." }`).
    pub monthly_salary: Money,
    /// Scheduled working days or hours (`> 0`).
    pub scheduled_units: i64,
    /// Units worked in first half (`1..15`).
    pub worked_units_first_half: i64,
    /// Total worked units in the month.
    pub worked_units_total: i64,
    /// Explicit rounding mode.
    pub rounding: RoundingMode,
}

/// Result of prorating salary into first-half advance, monthly total, and remainder (`Money` wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SalaryProrationResult {
    /// First-half advance (`1..15`).
    pub advance_first_half: Money,
    /// Full-month gross accrual.
    pub monthly_gross: Money,
    /// Remainder before withholdings.
    pub remainder_before_withholding: Money,
}

/// Pure Stage 1 `M1PayrollLiteCalculator` (`#![forbid(unsafe_code)]`, 0 floats).
pub struct M1PayrollLiteCalculator;

impl M1PayrollLiteCalculator {
    /// Computes prorated 1st-half advance, monthly gross, and remainder.
    pub fn calculate_salary_proration(
        i: &SalaryProrationInput,
    ) -> Result<SalaryProrationResult, ProblemDetails> {
        let bad = i.monthly_salary.minor < 0
            || i.scheduled_units <= 0
            || i.worked_units_first_half < 0
            || i.worked_units_total < i.worked_units_first_half
            || i.worked_units_total > i.scheduled_units;
        if bad {
            return Err(payroll_err(
                "aifina.payroll.invalid_proration_input",
                "invalid proration",
                422,
            ));
        }
        let r1 = RationalRate::new(i.worked_units_first_half, i.scheduled_units)
            .map_err(|e| payroll_err("aifina.payroll.invalid_rate", e.to_string(), 422))?;
        let r2 = RationalRate::new(i.worked_units_total, i.scheduled_units)
            .map_err(|e| payroll_err("aifina.payroll.invalid_rate", e.to_string(), 422))?;
        let adv = apply_rational_rate(i.monthly_salary.minor, r1, i.rounding)
            .map_err(|e| payroll_err("aifina.payroll.overflow", e.to_string(), 422))?;
        let tot = apply_rational_rate(i.monthly_salary.minor, r2, i.rounding)
            .map_err(|e| payroll_err("aifina.payroll.overflow", e.to_string(), 422))?;
        let cur = i.monthly_salary.currency;
        Ok(SalaryProrationResult {
            advance_first_half: Money::new(adv, cur)
                .map_err(|e| payroll_err("aifina.payroll.overflow", e.to_string(), 422))?,
            monthly_gross: Money::new(tot, cur)
                .map_err(|e| payroll_err("aifina.payroll.overflow", e.to_string(), 422))?,
            remainder_before_withholding: Money::new(tot - adv, cur)
                .map_err(|e| payroll_err("aifina.payroll.overflow", e.to_string(), 422))?,
        })
    }

    /// Reconstructs sticky fiscal-year privacy routing (`k >= 3`, `<= 50%` dominance, executive secret).
    #[must_use]
    pub fn aggregate_with_sticky_fiscal_year(
        org_id: &OrgId,
        fiscal_year: i32,
        target_month: &str,
        rows: &[FiscalYearPayrollRow],
    ) -> Vec<PayrollPostingBucket> {
        let mut by_month: BTreeMap<&str, Vec<PayrollAccrualInput>> = BTreeMap::new();
        for r in rows {
            by_month
                .entry(r.in_period_month.as_str())
                .or_default()
                .push(PayrollAccrualInput {
                    org_id: org_id.clone(),
                    fiscal_year,
                    direction_id: r.direction_id.clone(),
                    cost_account: r.cost_account.clone(),
                    person_id: r.person_id.clone(),
                    gross_minor: r.gross_minor,
                    is_executive_secret: r.is_executive_secret,
                });
        }
        let mut router = StickyPayrollRouter::default();
        let mut out = Vec::new();
        for (m, batch) in by_month {
            let b = router.aggregate_summary(&batch);
            if m == target_month {
                out = b;
            }
        }
        out
    }
}
