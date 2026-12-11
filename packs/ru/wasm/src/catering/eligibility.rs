//! Annual catering VAT exemption eligibility under Art. 149(3)(38) NK RF.

#![forbid(unsafe_code)]

use crate::math::{PackErr, RoundingMode, div_rounded_i128};
use alloc::{format, string::String};

/// Resolved limits and provenance of a composed, activated RU catering release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    /// Base federal pack digest.
    pub base_digest: String,
    /// Regional overlay pack digest.
    pub region_digest: String,
    /// Assessment year.
    pub year: i32,
    /// Two-digit region code.
    pub region: String,
    /// Maximum annual income in RUB minor units (`2_000_000_000_00` or `3_000_000_000_00`).
    pub income_limit_minor: i64,
    /// Minimum catering share in nanos (`700_000_000` for 70%).
    pub minimum_share_nano: i64,
    /// USN exemption limit in RUB minor units.
    pub usn_limit_minor: i64,
    /// Prior-year regional median monthly wage in RUB minor units.
    pub wage_limit_minor: i64,
}

/// Filed prior-year evidence from the organization's accounting and RSV records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnnualEvidence {
    /// Evidence owner organization ID.
    pub org_id: String,
    /// Reporting year (`policy.year - 1`).
    pub year: i32,
    /// Region used for the RSV benchmark.
    pub region: String,
    /// Confirmed annual income from all activities (RUB minor units).
    pub income_minor: i64,
    /// Own catering production income after own refunds (RUB minor units).
    pub own_net_minor: i64,
    /// Average monthly pay from filed RSV section 3 (RUB minor units).
    pub wage_minor: i64,
    /// Confirmed annual snapshot and filed RSV references.
    pub sources: [String; 2],
}

/// Current-year accounting evidence, including the first booked crossing of the USN limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turnover {
    /// Recognized income from all activities on the economic date (RUB minor units).
    pub income_minor: i64,
    /// Date (`YYYY-MM-DD`) and cumulative USN income (RUB minor units) at the first crossing.
    pub usn_crossing: Option<(String, i64)>,
}

/// Annual exemption decision.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Decision {
    /// `None` means evidence or policy is incomplete.
    pub eligible: Option<bool>,
    /// Date (`YYYY-MM-DD`) through which the exemption is retained.
    pub valid_through: Option<String>,
    /// Conditional loss date (`YYYY-01-01`) if current-year income exceeds limit.
    pub forecast: Option<String>,
    /// Confirmed USN limit crossing switch date (`YYYY-MM-01`) for an initially ineligible org.
    pub switch_on: Option<String>,
    /// Base and regional content hashes in that order.
    pub digests: Option<[String; 2]>,
}

fn parse_year(date_iso: &str) -> Result<i32, PackErr> {
    if date_iso.len() != 10 || date_iso.as_bytes()[4] != b'-' || date_iso.as_bytes()[7] != b'-' {
        return Err(PackErr::invalid("expected YYYY-MM-DD date"));
    }
    date_iso[..4]
        .parse::<i32>()
        .map_err(|_| PackErr::invalid("invalid year in date"))
}

fn next_month_first(date_iso: &str) -> Result<String, PackErr> {
    let year = parse_year(date_iso)?;
    let month: u32 = date_iso[5..7]
        .parse()
        .map_err(|_| PackErr::invalid("invalid month in date"))?;
    if !(1..=12).contains(&month) {
        return Err(PackErr::invalid("month out of range"));
    }
    if month == 12 {
        Ok(format!("{:04}-01-01", year + 1))
    } else {
        Ok(format!("{year:04}-{:02}-01", month + 1))
    }
}

/// Evaluate catering VAT exemption eligibility on `date_iso` (`YYYY-MM-DD`).
pub fn decide(
    org_id: &str,
    date_iso: &str,
    policy: Option<&Policy>,
    evidence: Option<&AnnualEvidence>,
    current: Option<&Turnover>,
) -> Result<Decision, PackErr> {
    let mut d = Decision::default();
    let eval_year = parse_year(date_iso)?;
    let Some(p) = policy.filter(|p| p.year == eval_year) else {
        return Ok(d);
    };
    d.digests = Some([p.base_digest.clone(), p.region_digest.clone()]);
    let Some(e) = evidence.filter(|e| {
        e.org_id == org_id
            && e.region == p.region
            && e.year.checked_add(1) == Some(p.year)
            && e.sources.iter().all(|s| !s.trim().is_empty())
    }) else {
        return Ok(d);
    };
    if e.income_minor <= 0 || e.wage_minor < 0 {
        return Ok(d);
    }
    let share = div_rounded_i128(
        i128::from(e.own_net_minor) * 1_000_000_000,
        i128::from(e.income_minor),
        RoundingMode::HalfUp,
    )?;
    let eligible = e.income_minor <= p.income_limit_minor
        && share >= i128::from(p.minimum_share_nano)
        && e.wage_minor >= p.wage_limit_minor;
    d.eligible = Some(eligible);
    if eligible {
        d.valid_through = Some(format!("{:04}-12-31", p.year));
        if current.is_some_and(|c| c.income_minor > p.income_limit_minor) {
            d.forecast = Some(format!("{:04}-01-01", p.year + 1));
        }
    } else if let Some((at, total_minor)) = current.and_then(|c| c.usn_crossing.as_ref())
        && parse_year(at)? == p.year
        && at.as_str() <= date_iso
        && *total_minor > p.usn_limit_minor
    {
        d.switch_on = Some(next_month_first(at)?);
    }
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catering_eligibility_evaluates_income_share_wage_and_usn_crossing() {
        let policy = Policy {
            base_digest: "base".into(),
            region_digest: "reg77".into(),
            year: 2026,
            region: "77".into(),
            income_limit_minor: 300_000_000_000,
            minimum_share_nano: 700_000_000,
            usn_limit_minor: 2_000_000_000,
            wage_limit_minor: 5_000_000,
        };
        let ev = AnnualEvidence {
            org_id: "org_1".into(),
            year: 2025,
            region: "77".into(),
            income_minor: 10_000_000_000,
            own_net_minor: 7_500_000_000,
            wage_minor: 6_000_000,
            sources: ["snap_1".into(), "rsv_1".into()],
        };
        let d = decide("org_1", "2026-06-15", Some(&policy), Some(&ev), None).expect("decide");
        assert_eq!(d.eligible, Some(true));
        assert_eq!(d.valid_through.as_deref(), Some("2026-12-31"));
    }
}
