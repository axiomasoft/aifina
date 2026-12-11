//! Statutory HR archival retention policy (125-ФЗ ст. 22.1 & payout tax hold).

use super::{CatalogAttrs, Result, attr};
use crate::support::invalid;
use aifina_core::BusinessDate;

const G: &str = "payroll_retention";
const R: &str = "125fz_art22_1";

/// Resolved archival retention rule for one HR case completion date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionPolicy {
    /// Target `hr_pii_vault.archive_lock_state`.
    pub archive_lock_state: String,
    /// Statutory retention horizon in years (`75` before 2003, `50` from 2003).
    pub retention_years: i16,
    /// Signed legal basis reference.
    pub legal_basis: String,
    /// Earliest permissible archival destruction date.
    pub retain_until: BusinessDate,
}

fn add_years(date: BusinessDate, years: i16) -> Result<BusinessDate> {
    let d = date.inner();
    let y = d.year().checked_add(years).ok_or_else(|| invalid("year"))?;
    let day = if d.month() == 2 && d.day() == 29 {
        28
    } else {
        d.day()
    };
    BusinessDate::new(y, d.month(), day).map_err(invalid)
}

/// Resolves 125-ФЗ archival lock state and horizon from signed pack data for `case_date`.
pub fn resolve_retention(attrs: &CatalogAttrs, case_date: BusinessDate) -> Result<RetentionPolicy> {
    let cutoff = BusinessDate::parse(attr(attrs, G, R, "cutoff_date")?).map_err(invalid)?;
    let (yk, sk, bk) = if case_date < cutoff {
        ("pre_cutoff_years", "pre_cutoff_state", "pre_cutoff_basis")
    } else {
        (
            "post_cutoff_years",
            "post_cutoff_state",
            "post_cutoff_basis",
        )
    };
    let years: i16 = attr(attrs, G, R, yk)?.parse().map_err(invalid)?;
    if years <= 0 {
        return Err(invalid("non-positive retention years"));
    }
    Ok(RetentionPolicy {
        archive_lock_state: attr(attrs, G, R, sk)?.into(),
        retention_years: years,
        legal_basis: attr(attrs, G, R, bk)?.into(),
        retain_until: add_years(case_date, years)?,
    })
}

/// Returns `true` iff the signed operational payout tax hold has elapsed by `as_of`.
pub fn tax_hold_elapsed(
    attrs: &CatalogAttrs,
    payout: BusinessDate,
    as_of: BusinessDate,
) -> Result<bool> {
    let y: i16 = attr(attrs, G, R, "tax_hold_years")?
        .parse()
        .map_err(invalid)?;
    if y <= 0 {
        return Err(invalid("non-positive tax_hold_years"));
    }
    Ok(as_of >= add_years(payout, y)?)
}
