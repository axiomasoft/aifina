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
use std::collections::{BTreeMap, BTreeSet};

use crate::ports::{RuVatPackConfig, RuVatSheetKind};

/// Derives canonical quarterly VAT period (`YYYY-Q1..Q4`) from a [`BusinessDate`].
#[must_use]
pub fn vat_period_for_date(date: BusinessDate) -> String {
    let d = date.inner();
    format!("{:04}-Q{}", d.year(), ((d.month() - 1) / 3) + 1)
}

fn parse_vat_period(p: &str) -> Result<(i16, i8), ProblemDetails> {
    if p.len() != 7 || &p.as_bytes()[4..6] != b"-Q" {
        return Err(bad_input(format!("invalid vat_period `{p}`")));
    }
    let y: i16 = p[0..4].parse().map_err(|_| bad_input("year"))?;
    let q: i8 = p[6..7].parse().map_err(|_| bad_input("quarter"))?;
    (1..=4)
        .contains(&q)
        .then_some((y, q))
        .ok_or_else(|| bad_input("quarter must be 1..=4"))
}
fn quarter_cutoff_date(p: &str, day: i8) -> Result<BusinessDate, ProblemDetails> {
    let (y, q) = parse_vat_period(p)?;
    let (ny, nm) = [(y, 4), (y, 7), (y, 10), (y + 1, 1)][usize::try_from(q - 1).unwrap_or(3)];
    BusinessDate::new(ny, nm, day).map_err(bad_err)
}
fn local_date_from_ms(ms: i64, tz_min: i32) -> Result<BusinessDate, ProblemDetails> {
    let sec = tz_min.checked_mul(60).ok_or_else(|| bad_input("tz"))?;
    let off = Offset::from_seconds(sec).map_err(bad_err)?;
    let d = off
        .to_datetime(Timestamp::from_millisecond(ms).map_err(bad_err)?)
        .date();
    BusinessDate::new(d.year(), d.month(), d.day()).map_err(bad_err)
}
pub(crate) fn add_years_inclusive(
    date: BusinessDate,
    years: i32,
) -> Result<BusinessDate, ProblemDetails> {
    let d = date.inner();
    let ty = i32::from(d.year())
        .checked_add(years)
        .and_then(|y| i16::try_from(y).ok());
    let ty = ty.ok_or_else(|| bad_input("year overflow"))?;
    let res = if d.month() == 2 && d.day() == 29 {
        BusinessDate::new(ty, 2, 29).or_else(|_| BusinessDate::new(ty, 2, 28))
    } else {
        BusinessDate::new(ty, d.month(), d.day())
    };
    res.map_err(bad_err)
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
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
    /// Persisted immutable 3-year expiry ceiling from `ru_vat_deduction_cap` when claiming an existing invoice.
    pub window_expires_on: Option<BusinessDate>,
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
        i: &FourDateCutoffInput,
    ) -> Result<FourDateCutoffDecision, ProblemDetails> {
        let tgt = parse_vat_period(&i.target_vat_period)?;
        let supplement_no = match i.target_sheet_kind {
            RuVatSheetKind::AdditionalSheet => 1,
            RuVatSheetKind::Main => {
                if i.period_lock_status == TaxPeriodLockState::FiledLocked {
                    let m = format!("{} main is FILED_LOCKED", i.target_vat_period);
                    return Err(err(409, "aifina.tax.period_locked", m));
                }
                0
            }
        };
        let acc = vat_period_for_date(i.title_transfer_date.max(i.physical_receipt_date));
        let sf_local = local_date_from_ms(i.sf_received_at_ms, i.org_tz_offset_minutes)?;
        let sf_p = vat_period_for_date(sf_local);
        let cut = quarter_cutoff_date(&acc, self.pack.statutory_limits.rule_25th_cutoff_day)?;
        let mut min_p = if parse_vat_period(&sf_p)? > parse_vat_period(&acc)? && sf_local > cut {
            sf_p
        } else {
            acc
        };
        if i.is_ukd_decrease {
            let cms = i.buyer_consent_at_ms;
            let cms =
                cms.ok_or_else(|| err(422, "aifina.tax.missing_buyer_consent", "no consent"))?;
            let cp = vat_period_for_date(local_date_from_ms(cms, i.org_tz_offset_minutes)?);
            let ckey = parse_vat_period(&cp)?;
            if tgt < ckey {
                let m = format!("UKD target {} < consent {cp}", i.target_vat_period);
                return Err(err(422, "aifina.tax.buyer_consent_period_mismatch", m));
            }
            if ckey > parse_vat_period(&min_p)? {
                min_p = cp;
            }
        }
        if tgt < parse_vat_period(&min_p)? {
            let m = format!("target {} < earliest {min_p}", i.target_vat_period);
            return Err(err(422, "aifina.tax.deduction_period_too_early", m));
        }
        Ok(FourDateCutoffDecision {
            resolved_vat_period: i.target_vat_period.clone(),
            resolved_sheet_kind: i.target_sheet_kind,
            supplement_no,
            sf_received_local_date: sf_local,
        })
    }

    /// Validates carryover rules, 3-year window, OS/NMA partial-split lock, and cumulative cap.
    pub fn validate_deduction_claim(&self, c: &DeductionClaimCheck) -> Result<(), ProblemDetails> {
        let ok_ccy = c.claim.currency == c.orig_vat.currency
            && c.cum_deducted.currency == c.orig_vat.currency;
        if !ok_ccy || c.claim.minor <= 0 || c.orig_vat.minor <= 0 || c.cum_deducted.minor < 0 {
            return Err(bad_input("invalid deduction claim currency or amount"));
        }
        let no_carry = matches!(
            c.origin_kind,
            DeductionOriginKind::AdvanceVat76
                | DeductionOriginKind::TaxAgent76Na
                | DeductionOriginKind::UkdAdjustment
        );
        if no_carry && c.claim_period != c.source_period {
            return Err(err(
                422,
                "aifina.tax.vat_carryover_not_allowed",
                "carryover forbidden",
            ));
        }
        let yrs = self.pack.statutory_limits.deduction_window_years;
        let exp = match c.window_expires_on {
            Some(pinned) => pinned,
            None => add_years_inclusive(c.orig_acceptance_date, yrs)?,
        };
        if c.claim_date > exp {
            let m = format!("claim {} > expiry {exp}", c.claim_date);
            return Err(err(422, "aifina.tax.vat_deduction_window_expired", m));
        }
        let os = c.no_partial_split || c.origin_kind == DeductionOriginKind::FixedOrIntangibleAsset;
        if os && c.claim.minor < c.orig_vat.minor {
            let m = "partial OS/NMA deduction forbidden";
            return Err(err(422, "aifina.tax.vat_os_partial_deduction_forbidden", m));
        }
        let new_cum = c.cum_deducted.checked_add(c.claim).map_err(bad_err)?;
        if new_cum.minor > c.orig_vat.minor {
            let m = format!("cum {} > invoice {}", new_cum.minor, c.orig_vat.minor);
            return Err(err(422, "aifina.tax.vat_deduction_cap_exceeded", m));
        }
        Ok(())
    }

    /// Computes quarterly Section 3 whole-ruble rounding write-off (`|delta| <= 50` kopecks, `NU = 0`).
    pub fn plan_section3_ruble_rounding(
        &self,
        net_vat: Money,
    ) -> Result<Option<Section3RoundingEntry>, ProblemDetails> {
        let q = div_rounded(i128::from(net_vat.minor), 1, RoundingMode::WholeUnitHalfUp)
            .map_err(bad_err)?;
        let rnd = i64::try_from(q).map_err(|_| bad_input("rounded payable overflow"))?;
        let delta = net_vat
            .minor
            .checked_sub(rnd)
            .ok_or_else(|| bad_input("ovf"))?;
        if delta == 0 {
            return Ok(None);
        }
        if delta.abs() > self.pack.statutory_limits.section3_ruble_rounding_max_minor {
            return Err(bad_input("section 3 rounding delta exceeds ceiling"));
        }
        let vat = self.pack.coa_code("vat_payable")?.to_owned();
        let (dr, cr) = if delta > 0 {
            (vat, self.pack.coa_code("other_income")?.to_owned())
        } else {
            (self.pack.coa_code("other_expense")?.to_owned(), vat)
        };
        Ok(Some(Section3RoundingEntry {
            debit_account: dr,
            credit_account: cr,
            amount: Money::new(delta.abs(), net_vat.currency).map_err(bad_err)?,
            nu_amount_minor: 0,
            rounded_payable: Money::new(rnd, net_vat.currency).map_err(bad_err)?,
        }))
    }

    /// Converts WASM `ru.vat.art170_5pct` output into a single Stage 6V [`Vat170Plan`] for `MonthCloseDAG`.
    pub fn build_stage_6v_plan(
        &self,
        snap: &Art170BatchSnapshot,
        out: &Art170Outcome,
        cur: CurrencyCode,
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
        let (coa, vp) = (&snap.coa_profile, self.pack.coa_code("vat_payable")?);
        let checks = [
            ("vat_payable", &coa.vat_payable),
            ("vat_input_overhead", &coa.vat_input_overhead),
            ("vat_input_os", &coa.vat_input_os),
            ("cost_adjustment_default", &coa.cost_adjustment_default),
        ];
        for (role, actual) in checks {
            if actual != self.pack.coa_code(role)? {
                return Err(role_mismatch("snapshot coa_profile mismatch"));
            }
        }
        if let Some(ref nma) = coa.vat_input_nma
            && nma != self.pack.coa_code("vat_input_nma")?
        {
            return Err(role_mismatch("snapshot coa_profile vat_input_nma mismatch"));
        }
        let signed: BTreeSet<&str> = self.pack.coa_profile.values().map(String::as_str).collect();
        let inputs: BTreeSet<&str> = self
            .pack
            .coa_profile
            .iter()
            .filter_map(|(k, v)| k.starts_with("vat_input_").then_some(v.as_str()))
            .collect();
        let (mut ded_g, mut cost_g) = (BTreeMap::new(), BTreeMap::new());
        let (mut s_ded, mut s_cost) = (0_i64, 0_i64);
        for s in &out.item_splits {
            if s.deductible_minor < 0 || s.to_cost_minor < 0 {
                return Err(bad_input("negative Art. 170 split"));
            }
            if !inputs.contains(s.input_vat_account.as_str())
                || !signed.contains(s.target_cost_account.as_str())
            {
                return Err(role_mismatch(
                    "Art. 170 split account not in signed profile",
                ));
            }
            if s.deductible_minor > 0 {
                s_ded = add_grp(
                    &mut ded_g,
                    vp,
                    &s.input_vat_account,
                    s.deductible_minor,
                    s_ded,
                )?;
            }
            if s.to_cost_minor > 0 {
                let (dr, cr) = (&s.target_cost_account, &s.input_vat_account);
                s_cost = add_grp(&mut cost_g, dr, cr, s.to_cost_minor, s_cost)?;
            }
        }
        if s_ded != out.vat_deducted_minor || s_cost != out.vat_to_cost_minor {
            return Err(bad_input("Art. 170 item_splits mismatch totals"));
        }
        let (p, st) = (&snap.period, CloseStage::Stage6vVatProportion);
        let mut entries = Vec::with_capacity(ded_g.len() + cost_g.len());
        for (groups, nu_sync, lbl) in [(ded_g, false, "credit"), (cost_g, true, "to cost")] {
            for ((dr, cr), a) in groups {
                let nu = if nu_sync { a } else { 0 };
                let memo = format!("Stage 6V Art.170 VAT {lbl} ({p})");
                entries.push(PlannedCloseEntry::new(
                    st,
                    dr,
                    cr,
                    a,
                    nu,
                    cur,
                    Some(p.clone()),
                    memo,
                ));
            }
        }
        Ok(Vat170Plan {
            snapshot: Vat170ProportionSnapshot {
                vat_period: p.clone(),
                taxable_revenue_minor: shp.taxable_rf_and_art148_minor,
                exempt_revenue_149_minor: shp.exempt_art149_minor,
                direct_exempt_cost_minor: exp.direct_exempt_minor,
                allocated_ohr_exempt_minor: out.allocated_ohr_exempt_minor,
                total_aggregate_cost_minor: total_exp,
                exempt_cost_share_ppm: out.ratio_exempt_ppm,
                barrier_5pct_passed: out.is_within_5pct_barrier,
                mixed_pool_vat_19_minor: out.shared_pool_minor,
                deductible_6802_minor: out.shared_deducted_minor,
                capitalized_cost_minor: out.shared_to_cost_minor,
            },
            entries,
            total_non_deductible_cost_minor: out.vat_to_cost_minor,
        })
    }
}

fn add_grp(
    g: &mut BTreeMap<(String, String), i64>,
    dr: &str,
    cr: &str,
    a: i64,
    s: i64,
) -> Result<i64, ProblemDetails> {
    let k = (dr.to_owned(), cr.to_owned());
    let cur = g.get(&k).copied().unwrap_or(0);
    g.insert(k, cur.checked_add(a).ok_or_else(|| bad_input("ovf"))?);
    s.checked_add(a).ok_or_else(|| bad_input("ovf"))
}

fn role_mismatch(msg: &str) -> ProblemDetails {
    err(422, "aifina.ledger.account_role_mismatch", msg)
}
fn err(status: u16, code: &str, detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string()).with_status(status)
}
fn bad_err(e: impl ToString) -> ProblemDetails {
    bad_input(e.to_string())
}
fn bad_input(detail: impl ToString) -> ProblemDetails {
    err(422, "aifina.tax.invalid_input", detail)
}
