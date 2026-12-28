//! Jurisdiction-neutral dual-track cross-border compliance router, deadlines, and zero-rate tracker.
use crate::invalid;
use aifina_core::{
    BusinessDate, Money, ProblemDetails, RationalRate, RoundingMode, apply_rational_rate,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Production calendar day kind supplied by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DayKind {
    /// Working day.
    Working,
    /// Pre-holiday shortened working day.
    Shortened,
    /// Weekend or public holiday.
    NonWorking,
}
/// Cross-border goods movement direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Outbound dispatch.
    Export,
    /// Inbound receipt or return import.
    Import,
}
/// Mutually exclusive cross-border compliance tracks (`Track1 ∩ Track2 == ∅`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ComplianceTrack {
    /// Track 1: marketplace buyout taxed domestically; exempt from seller customs statform.
    MarketplaceBuyoutDomestic,
    /// Track 2a: direct B2B export with customs statform and zero-rate confirmation window.
    DirectExportCustoms,
    /// Track 2b: direct B2C e-commerce export with customs statform and no zero-rate tracker.
    DirectExportB2cEcom,
    /// Track 2c: cross-border import with indirect-tax declaration and customs statform.
    CrossBorderImport,
}
/// Lifecycle status of a cross-border compliance queue item or zero-rate tracker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum QueueStatus {
    /// Awaiting filing or confirmation.
    Pending,
    /// Filed by the marketplace under Track 1 buyout.
    ExemptFiledByMarketplace,
    /// Filed and assigned an authority registration number.
    Submitted,
    /// Zero-rate documentary confirmation accepted in time.
    ConfirmedZeroRate,
    /// Returned after filing; awaiting superseding cancellation.
    PendingCancellationOnReturn,
    /// Confirmation window expired; domestic fallback tax accrued.
    ExpiredRecalcTax,
}
/// Policy-supplied windows and rounding settings (zero hardcoded country numbers).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompliancePolicy {
    /// Buyout domestic invoice window in calendar days.
    pub buyout_invoice_days: u16,
    /// Customs statform working-day index in the next month.
    pub customs_stat_working_days: u16,
    /// Import indirect-tax declaration calendar day in the next month (`1..=28`).
    pub import_declaration_day: u8,
    /// Zero-rate B2B documentary confirmation window in calendar days.
    pub zero_rate_confirm_days: u16,
    /// Explicit rounding mode for fallback tax recalculation.
    pub rounding_mode: RoundingMode,
    /// Target GL account role for expired zero-rate tax accrual.
    pub recalc_account_role: String,
}
/// Result of routing a cross-border line with all applicable filing deadlines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutedCompliance {
    /// Assigned mutually exclusive compliance track.
    pub track: ComplianceTrack,
    /// Initial queue status.
    pub status: QueueStatus,
    /// Track 1 buyout domestic invoice deadline (`min(notify + days, eom)`).
    pub buyout_due_on: Option<BusinessDate>,
    /// Track 2 customs statistical report deadline (`N`-th working day of next month).
    pub customs_stat_due_on: Option<BusinessDate>,
    /// Import indirect-tax declaration deadline (`day`-th of next month).
    pub import_declaration_due_on: Option<BusinessDate>,
    /// Earliest applicable filing SLA date.
    pub sla_due_on: BusinessDate,
    /// Documentary zero-rate confirmation deadline (`economic_date + confirm_days`).
    pub zero_rate_confirm_due_on: Option<BusinessDate>,
}
/// Tracks B2B zero-rate documentary confirmation and post-expiry tax recalculation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZeroRateTracker {
    /// Original export shipment date.
    pub shipment_date: BusinessDate,
    /// Final inclusive date for documentary confirmation.
    pub confirm_due_on: BusinessDate,
    /// Current tracker status (`Pending`, `ConfirmedZeroRate`, or `ExpiredRecalcTax`).
    pub status: QueueStatus,
    /// Authority confirmation list reference when confirmed.
    pub confirmation_ref: Option<String>,
    /// Recalculated fallback tax amount when expired.
    pub recalc_tax: Option<Money>,
    export_base: Money,
    fallback_rate: RationalRate,
}
fn bad(msg: impl ToString, status: u16) -> ProblemDetails {
    invalid(msg).with_status(status)
}
fn next_month_day(date: BusinessDate, day: i8) -> Result<BusinessDate, ProblemDetails> {
    let d = date.inner();
    let (y, m) = if d.month() == 12 {
        (d.year().checked_add(1).ok_or_else(|| bad("year", 422))?, 1)
    } else {
        (d.year(), d.month() + 1)
    };
    BusinessDate::new(y, m, day).map_err(invalid)
}
/// Computes Track 1 buyout deadline `min(notify + days, eom(eco))`.
pub fn buyout_deadline(
    eco: BusinessDate,
    notify: BusinessDate,
    days: u16,
) -> Result<BusinessDate, ProblemDetails> {
    if days == 0 {
        return Err(bad("buyout days must be > 0", 422));
    }
    let e = eco.inner();
    let eom = BusinessDate::new(e.year(), e.month(), e.days_in_month()).map_err(invalid)?;
    Ok(notify
        .checked_add_days(i32::from(days))
        .map_err(invalid)?
        .min(eom))
}
/// Counts `n` working/shortened days from the 1st of the month after `eco`.
pub fn nth_working_day_of_next_month(
    eco: BusinessDate,
    n: u16,
    cal: &BTreeMap<BusinessDate, DayKind>,
) -> Result<BusinessDate, ProblemDetails> {
    if n == 0 {
        return Err(bad("working days must be > 0", 422));
    }
    let (mut day, mut seen) = (next_month_day(eco, 1)?, 0u16);
    loop {
        let k = cal.get(&day).copied().ok_or_else(|| bad(day, 422))?;
        seen += u16::from(matches!(k, DayKind::Working | DayKind::Shortened));
        if seen == n {
            return Ok(day);
        }
        day = day.checked_add_days(1).map_err(invalid)?;
    }
}
/// Routes a cross-border line onto exactly one mutually exclusive compliance track.
pub fn route_cross_border(
    dates: (BusinessDate, Option<BusinessDate>),
    flags: (bool, Direction, bool),
    p: &CompliancePolicy,
    cal: &BTreeMap<BusinessDate, DayKind>,
) -> Result<RoutedCompliance, ProblemDetails> {
    use {ComplianceTrack::*, QueueStatus::*};
    let ((eco, notify), (buyout, dir, is_b2b)) = (dates, flags);
    let mut r = RoutedCompliance {
        track: MarketplaceBuyoutDomestic,
        status: Pending,
        buyout_due_on: None,
        customs_stat_due_on: None,
        import_declaration_due_on: None,
        sla_due_on: eco,
        zero_rate_confirm_due_on: None,
    };
    if buyout {
        if dir == Direction::Import {
            return Err(bad("import cannot use buyout track", 422));
        }
        let due = buyout_deadline(eco, notify.unwrap_or(eco), p.buyout_invoice_days)?;
        (r.status, r.buyout_due_on, r.sla_due_on) = (ExemptFiledByMarketplace, Some(due), due);
        return Ok(r);
    }
    let stat = nth_working_day_of_next_month(eco, p.customs_stat_working_days, cal)?;
    (r.customs_stat_due_on, r.sla_due_on) = (Some(stat), stat);
    if dir == Direction::Import {
        if !(1..=28).contains(&p.import_declaration_day) {
            return Err(bad("import day must be 1..=28", 422));
        }
        let imp = next_month_day(eco, p.import_declaration_day as i8)?;
        r.track = CrossBorderImport;
        (r.import_declaration_due_on, r.sla_due_on) = (Some(imp), stat.min(imp));
    } else if is_b2b {
        if p.zero_rate_confirm_days == 0 {
            return Err(bad("zero-rate window must be > 0", 422));
        }
        let d = eco.checked_add_days(i32::from(p.zero_rate_confirm_days));
        (r.track, r.zero_rate_confirm_due_on) = (DirectExportCustoms, Some(d.map_err(invalid)?));
    } else {
        r.track = DirectExportB2cEcom;
    }
    Ok(r)
}
/// Verifies `Track1 ∩ Track2 == ∅` and per-item track/deadline bijection.
pub fn verify_track_disjointness<'a>(
    items: impl IntoIterator<Item = (&'a str, &'a RoutedCompliance)>,
) -> Result<(), ProblemDetails> {
    use ComplianceTrack::*;
    let mut seen = BTreeSet::new();
    for (id, x) in items {
        if !seen.insert(id) {
            return Err(bad(format!("duplicate track assignment for `{id}`"), 409));
        }
        let buyout = x.track == MarketplaceBuyoutDomestic;
        let sla = [
            x.buyout_due_on,
            x.customs_stat_due_on,
            x.import_declaration_due_on,
        ]
        .into_iter()
        .flatten()
        .min();
        if (x.status == QueueStatus::ExemptFiledByMarketplace) != buyout
            || x.buyout_due_on.is_some() != buyout
            || x.customs_stat_due_on.is_some() == buyout
            || x.import_declaration_due_on.is_some() != (x.track == CrossBorderImport)
            || x.zero_rate_confirm_due_on.is_some() != (x.track == DirectExportCustoms)
            || sla != Some(x.sla_due_on)
        {
            return Err(bad(format!("bijection violated for `{id}`"), 409));
        }
    }
    Ok(())
}
/// Transitions a submitted customs entry to `PendingCancellationOnReturn`.
pub fn cancel_on_return(
    current: QueueStatus,
    prev_reg: Option<&str>,
) -> Result<(QueueStatus, String), ProblemDetails> {
    if !matches!(
        current,
        QueueStatus::Submitted | QueueStatus::ConfirmedZeroRate
    ) {
        return Err(bad("return cancellation requires a submitted filing", 409));
    }
    let r = prev_reg.map(str::trim).filter(|s| !s.is_empty());
    Ok((
        QueueStatus::PendingCancellationOnReturn,
        r.ok_or_else(|| bad("reg", 422))?.into(),
    ))
}
impl ZeroRateTracker {
    /// Initializes a zero-rate confirmation tracker from a direct B2B export shipment.
    pub fn new(
        shipment_date: BusinessDate,
        export_base: Money,
        fallback_rate: RationalRate,
        pol: &CompliancePolicy,
    ) -> Result<Self, ProblemDetails> {
        let days = pol.zero_rate_confirm_days;
        if export_base.minor <= 0 || days == 0 || pol.recalc_account_role.trim().is_empty() {
            return Err(bad("invalid zero-rate tracker parameters", 422));
        }
        let due = shipment_date
            .checked_add_days(i32::from(days))
            .map_err(invalid)?;
        Ok(Self {
            shipment_date,
            confirm_due_on: due,
            status: QueueStatus::Pending,
            confirmation_ref: None,
            recalc_tax: None,
            export_base,
            fallback_rate,
        })
    }
    /// Records documentary confirmation on or before `confirm_due_on`.
    pub fn confirm(&mut self, on: BusinessDate, reference: &str) -> Result<(), ProblemDetails> {
        let r = reference.trim();
        if self.status != QueueStatus::Pending {
            return Err(bad("tracker not pending", 409));
        }
        if r.is_empty() || on < self.shipment_date || on > self.confirm_due_on {
            return Err(bad("invalid or late confirmation", 422));
        }
        (self.status, self.confirmation_ref) = (QueueStatus::ConfirmedZeroRate, Some(r.into()));
        Ok(())
    }
    /// Evaluates expiry at `as_of`; after `confirm_due_on`, accrues fallback tax and emits `"RED"`.
    pub fn evaluate_expiry(
        &mut self,
        as_of: BusinessDate,
        pol: &CompliancePolicy,
    ) -> Result<Option<(&'static str, Money, String)>, ProblemDetails> {
        if self.status != QueueStatus::Pending || as_of <= self.confirm_due_on {
            return Ok(None);
        }
        let m = apply_rational_rate(
            self.export_base.minor,
            self.fallback_rate,
            pol.rounding_mode,
        );
        let tax = Money::new(m.map_err(invalid)?, self.export_base.currency).map_err(invalid)?;
        (self.status, self.recalc_tax) = (QueueStatus::ExpiredRecalcTax, Some(tax));
        Ok(Some(("RED", tax, pol.recalc_account_role.clone())))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::CurrencyCode;
    fn d(s: &str) -> Result<BusinessDate, ProblemDetails> {
        BusinessDate::parse(s).map_err(invalid)
    }
    #[test]
    fn dual_track_deadlines_and_180d_expiry() -> Result<(), ProblemDetails> {
        use {ComplianceTrack::*, Direction::*, QueueStatus::*};
        let pol = CompliancePolicy {
            buyout_invoice_days: 7,
            customs_stat_working_days: 10,
            import_declaration_day: 20,
            zero_rate_confirm_days: 180,
            rounding_mode: RoundingMode::HalfUp,
            recalc_account_role: "tax.recalc".into(),
        };
        let mut cal = BTreeMap::new();
        for day in 1..=30i8 {
            let k = match day {
                6 | 7 | 12 | 13 | 14 | 20 | 21 | 27 | 28 => DayKind::NonWorking,
                11 => DayKind::Shortened,
                _ => DayKind::Working,
            };
            cal.insert(BusinessDate::new(2026, 6, day).map_err(invalid)?, k);
        }
        let go = |e, n, b, dir| route_cross_border((e, n), (b, dir, true), &pol, &cal);
        let b = go(d("2026-04-26")?, Some(d("2026-04-26")?), true, Export)?;
        assert_eq!(
            (b.track, b.status),
            (MarketplaceBuyoutDomestic, ExemptFiledByMarketplace)
        );
        assert_eq!(
            (b.buyout_due_on, b.customs_stat_due_on),
            (Some(d("2026-04-30")?), None)
        );
        let dir = go(d("2026-05-15")?, None, false, Export)?;
        assert_eq!(dir.track, DirectExportCustoms);
        assert_eq!(dir.customs_stat_due_on, Some(d("2026-06-15")?));
        assert_eq!(dir.zero_rate_confirm_due_on, Some(d("2026-11-11")?));
        let miss = go(d("2026-07-01")?, None, false, Export);
        assert_eq!(miss.err().map(|e| e.status), Some(422));
        let imp = go(d("2026-05-18")?, None, false, Import)?;
        assert_eq!(imp.track, CrossBorderImport);
        assert_eq!(imp.import_declaration_due_on, Some(d("2026-06-20")?));
        assert_eq!(imp.customs_stat_due_on, Some(d("2026-06-15")?));
        let c = cancel_on_return(Submitted, Some("S-42"))?;
        assert_eq!(c, (PendingCancellationOnReturn, "S-42".into()));
        let bad_c = cancel_on_return(Pending, Some("S-42"));
        assert_eq!(bad_c.err().map(|e| e.status), Some(409));
        let base = Money::new(1_000_010, CurrencyCode::RUB).map_err(invalid)?;
        let rate = RationalRate::new(5, 100).map_err(invalid)?;
        let mut ok_t = ZeroRateTracker::new(d("2026-05-15")?, base, rate, &pol)?;
        ok_t.confirm(d("2026-11-11")?, "LIST-Q4-01")?;
        assert_eq!(ok_t.status, ConfirmedZeroRate);
        assert!(ok_t.evaluate_expiry(d("2026-11-12")?, &pol)?.is_none());
        let mut exp = ZeroRateTracker::new(d("2026-05-15")?, base, rate, &pol)?;
        assert!(exp.evaluate_expiry(d("2026-11-11")?, &pol)?.is_none());
        let a = exp.evaluate_expiry(d("2026-11-12")?, &pol)?;
        let (light, tax, _) = a.ok_or_else(|| invalid("alert"))?;
        assert_eq!(
            (exp.status, light, tax.minor),
            (ExpiredRecalcTax, "RED", 50_001)
        );
        verify_track_disjointness([("l1", &b), ("l2", &dir), ("l3", &imp)])?;
        let dup = verify_track_disjointness([("l1", &b), ("l1", &dir)]);
        assert_eq!(dup.err().map(|e| e.status), Some(409));
        Ok(())
    }
}
