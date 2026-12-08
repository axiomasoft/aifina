//! Books 1137 / PP No. 26 service: 4-date cutoff, 3-year deduction cap, OS/NMA partial-split lock,
//! Section 3 ruble rounding, and Stage 6V Art. 170 bridge (`#![forbid(unsafe_code)]`).

#![forbid(unsafe_code)]

use aifina_core::{BusinessDate, CurrencyCode, Money, ProblemDetails, RoundingMode, div_rounded};
use aifina_ledger::domain::month_close::stages_tax::{Vat170Plan, Vat170ProportionSnapshot};
use aifina_ledger::domain::month_close::{CloseStage, PlannedCloseEntry};
use aifina_ledger::domain::settlement::TaxPeriodLockState;
use aifina_pack_ru_wasm::vat::separate_5pct_ppm::{Art170BatchSnapshot, Art170Outcome};
use jiff::Timestamp;
use jiff::tz::Offset;

use crate::ports::{RuVatPackConfig, RuVatSheetKind};

/// Derives canonical quarterly VAT period (`YYYY-Q1..Q4`) from a [`BusinessDate`].
#[must_use]
pub fn vat_period_for_date(date: BusinessDate) -> String {
    let d = date.inner();
    format!("{:04}-Q{}", d.year(), ((d.month() - 1) / 3) + 1)
}

/// Computes the next quarter string after `YYYY-Qn`.
pub fn next_vat_period(period: &str) -> Result<String, ProblemDetails> {
    let (y, q) = parse_vat_period(period)?;
    Ok(if q == 4 {
        format!("{:04}-Q1", y + 1)
    } else {
        format!("{:04}-Q{}", y, q + 1)
    })
}

fn parse_vat_period(period: &str) -> Result<(i16, i8), ProblemDetails> {
    if period.len() != 7 || &period.as_bytes()[4..6] != b"-Q" {
        return Err(bad_input(format!("invalid vat_period `{period}`")));
    }
    let y: i16 = period[0..4].parse().map_err(|_| bad_input("year"))?;
    let q: i8 = period[6..7].parse().map_err(|_| bad_input("quarter"))?;
    if !(1..=4).contains(&q) {
        return Err(bad_input("vat_period quarter must be 1..=4"));
    }
    Ok((y, q))
}

fn quarter_cutoff_date(period: &str, cutoff_day: i8) -> Result<BusinessDate, ProblemDetails> {
    let (y, q) = parse_vat_period(period)?;
    let (ny, nm) = [(y, 4), (y, 7), (y, 10), (y + 1, 1)][usize::try_from(q - 1).unwrap_or(3)];
    BusinessDate::new(ny, nm, cutoff_day).map_err(|e| bad_input(e.to_string()))
}

fn local_date_from_ms(ts_ms: i64, tz_offset_minutes: i32) -> Result<BusinessDate, ProblemDetails> {
    let secs = tz_offset_minutes
        .checked_mul(60)
        .ok_or_else(|| bad_input("tz overflow"))?;
    let off = Offset::from_seconds(secs).map_err(|e| bad_input(e.to_string()))?;
    let ts = Timestamp::from_millisecond(ts_ms).map_err(|e| bad_input(e.to_string()))?;
    let d = off.to_datetime(ts).date();
    BusinessDate::new(d.year(), d.month(), d.day()).map_err(|e| bad_input(e.to_string()))
}

fn add_years_inclusive(date: BusinessDate, years: i32) -> Result<BusinessDate, ProblemDetails> {
    let d = date.inner();
    let ty = i32::from(d.year())
        .checked_add(years)
        .and_then(|y| i16::try_from(y).ok())
        .ok_or_else(|| bad_input("year overflow"))?;
    if d.month() == 2 && d.day() == 29 {
        BusinessDate::new(ty, 2, 29)
            .or_else(|_| BusinessDate::new(ty, 2, 28))
            .map_err(|e| bad_input(e.to_string()))
    } else {
        BusinessDate::new(ty, d.month(), d.day()).map_err(|e| bad_input(e.to_string()))
    }
}

/// 4-date cutoff evaluation input (`OPUS-Z6-08`, Art. 172 p. 1.1 & p. 10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FourDateCutoffInput {
    /// Legal title transfer date.
    pub title_transfer_date: BusinessDate,
    /// Physical receipt & acceptance date.
    pub physical_receipt_date: BusinessDate,
    /// Trusted SF receipt timestamp (Unix ms).
    pub sf_received_at_ms: i64,
    /// Injected organization timezone offset from UTC in minutes.
    pub org_tz_offset_minutes: i32,
    /// Optional buyer consent timestamp (mandatory for seller UKD decrease).
    pub buyer_consent_at_ms: Option<i64>,
    /// True for seller UKD decrease deduction (Art. 172 p. 10).
    pub is_ukd_decrease: bool,
    /// Requested target quarter (`YYYY-Q1..Q4`).
    pub target_vat_period: String,
    /// Requested target sheet (`main` or `additional_sheet`).
    pub target_sheet_kind: RuVatSheetKind,
    /// Authoritative `tax_period_lock` state for `target_vat_period`.
    pub period_lock_status: TaxPeriodLockState,
}

/// Deterministic routing decision produced by [`VatBooks1137Service::evaluate_four_date_cutoff`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FourDateCutoffDecision {
    /// Resolved quarter (`YYYY-Q1..Q4`).
    pub resolved_vat_period: String,
    /// Resolved sheet kind (`main` or `additional_sheet`).
    pub resolved_sheet_kind: RuVatSheetKind,
    /// Supplement number (`0` for `main`, `>= 1` for `additional_sheet`).
    pub supplement_no: i32,
    /// Local receipt date used for the rule-of-25th check.
    pub sf_received_local_date: BusinessDate,
}

/// Origin classification governing carryover eligibility (Art. 172).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeductionOriginKind {
    /// Standard purchase of goods/services (carryover allowed within 3 years).
    StandardPurchase,
    /// Fixed or intangible asset (`19.01`/`19.02`, full carryover within 3 years; NO partial split).
    FixedOrIntangibleAsset,
    /// Advance VAT (`76.АВ`, `76.ВА`) — carryover forbidden.
    AdvanceVat76,
    /// Tax agent VAT (`76.НА`) — carryover forbidden.
    TaxAgent76Na,
    /// UKD decrease adjustment — carryover forbidden.
    UkdAdjustment,
}

/// Input to [`VatBooks1137Service::validate_deduction_claim`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeductionClaimCheck {
    /// Origin kind governing carryover and partial-split rules.
    pub origin_kind: DeductionOriginKind,
    /// Quarter when right to deduct arose.
    pub source_period: String,
    /// Quarter in which the claim is being posted.
    pub claim_period: String,
    /// Origination date starting the 3-year window.
    pub orig_acceptance_date: BusinessDate,
    /// Claim date checked against the 3-year expiry ceiling.
    pub claim_date: BusinessDate,
    /// Original incoming invoice VAT.
    pub orig_vat: Money,
    /// Cumulative VAT already deducted on this invoice before this claim.
    pub cum_deducted: Money,
    /// Claimed deduction amount (`> 0`).
    pub claim: Money,
    /// Explicit OS/NMA lock stored on `ru_vat_invoice.no_partial_split`.
    pub no_partial_split: bool,
}

/// Quarterly Section 3 whole-ruble rounding write-off (Art. 52 p. 6; `nu_amount_minor = 0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section3RoundingEntry {
    /// Debit account from `.atcp`.
    pub debit_account: String,
    /// Credit account from `.atcp`.
    pub credit_account: String,
    /// Positive write-off amount (`<= section3_ruble_rounding_max_minor`).
    pub amount: Money,
    /// Strictly zero in tax accounting (NU).
    pub nu_amount_minor: i64,
    /// Rounded whole-ruble payable amount.
    pub rounded_payable: Money,
}

/// Pure Books 1137 / PP No. 26 domain service configured from signed `.atcp` data.
#[derive(Debug, Clone)]
pub struct VatBooks1137Service {
    pack: RuVatPackConfig,
}

impl VatBooks1137Service {
    /// Constructs the service strictly from signed `.atcp` pack configuration.
    #[must_use]
    pub const fn new(pack: RuVatPackConfig) -> Self {
        Self { pack }
    }

    /// Evaluates the 4-date cutoff (`OPUS-Z6-08`) and Rule of 25th across any injected timezone.
    pub fn evaluate_four_date_cutoff(
        &self,
        input: &FourDateCutoffInput,
    ) -> Result<FourDateCutoffDecision, ProblemDetails> {
        let _ = parse_vat_period(&input.target_vat_period)?;
        let acc_period =
            vat_period_for_date(input.title_transfer_date.max(input.physical_receipt_date));
        let sf_local = local_date_from_ms(input.sf_received_at_ms, input.org_tz_offset_minutes)?;
        let sf_period = vat_period_for_date(sf_local);

        if input.is_ukd_decrease {
            let consent_ms = input.buyer_consent_at_ms.ok_or_else(|| {
                err(
                    422,
                    "aifina.tax.missing_buyer_consent",
                    "seller UKD decrease requires buyer_consent_at",
                )
            })?;
            let consent_period =
                vat_period_for_date(local_date_from_ms(consent_ms, input.org_tz_offset_minutes)?);
            if input.target_vat_period < consent_period {
                return Err(err(
                    422,
                    "aifina.tax.buyer_consent_period_mismatch",
                    format!(
                        "UKD target {} precedes consent period {consent_period}",
                        input.target_vat_period
                    ),
                ));
            }
        }
        if input.target_sheet_kind == RuVatSheetKind::AdditionalSheet {
            return Ok(FourDateCutoffDecision {
                resolved_vat_period: input.target_vat_period.clone(),
                resolved_sheet_kind: RuVatSheetKind::AdditionalSheet,
                supplement_no: 1,
                sf_received_local_date: sf_local,
            });
        }
        if input.period_lock_status == TaxPeriodLockState::FiledLocked {
            return Err(err(
                409,
                "aifina.tax.period_locked",
                format!(
                    "main sheet for `{}` is FILED_LOCKED",
                    input.target_vat_period
                ),
            ));
        }
        let resolved_vat_period = if input.target_vat_period == acc_period
            && sf_period > acc_period
            && sf_local
                > quarter_cutoff_date(&acc_period, self.pack.statutory_limits.rule_25th_cutoff_day)?
        {
            sf_period
        } else {
            input.target_vat_period.clone()
        };
        Ok(FourDateCutoffDecision {
            resolved_vat_period,
            resolved_sheet_kind: RuVatSheetKind::Main,
            supplement_no: 0,
            sf_received_local_date: sf_local,
        })
    }

    /// Validates carryover rules, 3-year window, OS/NMA partial-split lock, and cumulative cap.
    pub fn validate_deduction_claim(
        &self,
        check: &DeductionClaimCheck,
    ) -> Result<(), ProblemDetails> {
        if check.claim.currency != check.orig_vat.currency
            || check.cum_deducted.currency != check.orig_vat.currency
            || check.claim.minor <= 0
            || check.orig_vat.minor <= 0
            || check.cum_deducted.minor < 0
        {
            return Err(bad_input("invalid deduction claim currency or amount"));
        }
        if matches!(
            check.origin_kind,
            DeductionOriginKind::AdvanceVat76
                | DeductionOriginKind::TaxAgent76Na
                | DeductionOriginKind::UkdAdjustment
        ) && check.claim_period != check.source_period
        {
            return Err(err(
                422,
                "aifina.tax.vat_carryover_not_allowed",
                "carryover outside origination period forbidden for 76.AV/76.VA/76.NA/UKD",
            ));
        }
        let expiry = add_years_inclusive(
            check.orig_acceptance_date,
            self.pack.statutory_limits.deduction_window_years,
        )?;
        if check.claim_date > expiry {
            return Err(err(
                422,
                "aifina.tax.vat_deduction_window_expired",
                format!(
                    "claim date {} exceeds 3-year window ending {expiry}",
                    check.claim_date
                ),
            ));
        }
        let os_lock = check.no_partial_split
            || check.origin_kind == DeductionOriginKind::FixedOrIntangibleAsset;
        if os_lock && check.claim.minor < check.orig_vat.minor {
            return Err(err(
                422,
                "aifina.tax.vat_os_partial_deduction_forbidden",
                "partial split VAT deduction forbidden for OS/NMA (Art. 172 p. 1)",
            ));
        }
        let new_cum = check
            .cum_deducted
            .checked_add(check.claim)
            .map_err(|e| bad_input(e.to_string()))?;
        if new_cum.minor > check.orig_vat.minor {
            return Err(err(
                422,
                "aifina.tax.vat_deduction_cap_exceeded",
                format!(
                    "cumulative deduction {} exceeds invoice VAT {}",
                    new_cum.minor, check.orig_vat.minor
                ),
            ));
        }
        Ok(())
    }

    /// Computes quarterly Section 3 whole-ruble rounding write-off (`|delta| <= 50` kopecks, `NU = 0`).
    pub fn plan_section3_ruble_rounding(
        &self,
        net_vat_6802: Money,
    ) -> Result<Option<Section3RoundingEntry>, ProblemDetails> {
        let rounded_minor = i64::try_from(
            div_rounded(
                i128::from(net_vat_6802.minor),
                1,
                RoundingMode::WholeUnitHalfUp,
            )
            .map_err(|e| bad_input(e.to_string()))?,
        )
        .map_err(|_| bad_input("rounded payable overflow"))?;
        let delta = net_vat_6802
            .minor
            .checked_sub(rounded_minor)
            .ok_or_else(|| bad_input("ovf"))?;
        if delta == 0 {
            return Ok(None);
        }
        if delta.abs() > self.pack.statutory_limits.section3_ruble_rounding_max_minor {
            return Err(bad_input(
                "section 3 rounding delta exceeds statutory ceiling",
            ));
        }
        let vat = self.pack.coa_code("vat_payable")?.to_owned();
        let (debit_account, credit_account) = if delta > 0 {
            (vat, self.pack.coa_code("other_income")?.to_owned())
        } else {
            (self.pack.coa_code("other_expense")?.to_owned(), vat)
        };
        Ok(Some(Section3RoundingEntry {
            debit_account,
            credit_account,
            amount: Money::new(delta.abs(), net_vat_6802.currency)
                .map_err(|e| bad_input(e.to_string()))?,
            nu_amount_minor: 0,
            rounded_payable: Money::new(rounded_minor, net_vat_6802.currency)
                .map_err(|e| bad_input(e.to_string()))?,
        }))
    }

    /// Converts WASM `ru.vat.art170_5pct` output into a single Stage 6V [`Vat170Plan`] for `MonthCloseDAG`.
    pub fn build_stage_6v_plan(
        &self,
        snap: &Art170BatchSnapshot,
        outcome: &Art170Outcome,
        currency: CurrencyCode,
    ) -> Result<Vat170Plan, ProblemDetails> {
        let (exp, shp) = (
            &snap.quarterly_expenses_ex_vat,
            &snap.quarterly_shipments_ex_vat,
        );
        let total_exp = exp
            .direct_taxable_minor
            .checked_add(exp.direct_exempt_minor)
            .and_then(|v| v.checked_add(exp.general_overhead_minor))
            .ok_or_else(|| bad_input("total expense overflow"))?;
        let pool = self.pack.coa_code("vat_input_overhead")?;
        let mut entries = Vec::new();
        if outcome.vat_deducted_minor > 0 {
            entries.push(PlannedCloseEntry::new(
                CloseStage::Stage6vVatProportion,
                self.pack.coa_code("vat_payable")?,
                pool,
                outcome.vat_deducted_minor,
                0,
                currency,
                Some(snap.period.clone()),
                format!("Stage 6V Art.170 VAT credit ({})", snap.period),
            ));
        }
        if outcome.vat_to_cost_minor > 0 {
            entries.push(PlannedCloseEntry::new(
                CloseStage::Stage6vVatProportion,
                self.pack.coa_code("cost_adjustment_default")?,
                pool,
                outcome.vat_to_cost_minor,
                outcome.vat_to_cost_minor,
                currency,
                Some(snap.period.clone()),
                format!("Stage 6V Art.170 VAT to cost ({})", snap.period),
            ));
        }
        Ok(Vat170Plan {
            snapshot: Vat170ProportionSnapshot {
                vat_period: snap.period.clone(),
                taxable_revenue_minor: shp.taxable_rf_and_art148_minor,
                exempt_revenue_149_minor: shp.exempt_art149_minor,
                direct_exempt_cost_minor: exp.direct_exempt_minor,
                allocated_ohr_exempt_minor: 0,
                total_aggregate_cost_minor: total_exp,
                exempt_cost_share_ppm: outcome.ratio_exempt_ppm,
                barrier_5pct_passed: outcome.is_within_5pct_barrier,
                mixed_pool_vat_19_minor: outcome.shared_pool_minor,
                deductible_6802_minor: outcome.shared_deducted_minor,
                capitalized_cost_minor: outcome.shared_to_cost_minor,
            },
            entries,
            total_non_deductible_cost_minor: outcome.vat_to_cost_minor,
        })
    }
}

fn err(status: u16, code: &str, detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string()).with_status(status)
}
fn bad_input(detail: impl ToString) -> ProblemDetails {
    err(422, "aifina.tax.invalid_input", detail)
}
