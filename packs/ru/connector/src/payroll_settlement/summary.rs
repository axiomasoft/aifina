//! Anonymous summary GL leg planner (`k >= 3`, `<= 50%` dominance, sticky fiscal-year rollup).

use super::{CatalogAttrs, Result, attr};
use crate::usn::invalid;
use aifina_authz::{MIN_K_ANONYMITY, PayrollAccrualInput, StickyPayrollRouter};
use aifina_core::{BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::ports::payroll::FiscalYearPayrollRow;
use serde::Serialize;
use std::collections::BTreeMap;

/// Anonymous summary GL posting leg (`party_id = NULL`, `is_sensitive = true`, zero PII).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SummaryGlLeg {
    /// Target direction (`None` when rolled up to org overhead).
    pub direction_id: Option<PrefixedUlid>,
    /// Debit cost account (`20.01`/`25`/`26`/`44` per signed profile).
    pub debit_account: String,
    /// Credit payroll liability account (`70` per signed profile).
    pub credit_account: String,
    /// Anonymous total amount.
    pub amount: Money,
    /// Distinct person count in this bucket.
    pub distinct_people: usize,
    /// Whether rolled up by `k < 3`, dominance, executive secret, or sticky state.
    pub rolled_up: bool,
    /// Always `true` on both legs.
    pub is_sensitive: bool,
}

/// Complete anonymous summary posting plan for a target month.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryPlan {
    /// Anonymous summary GL legs ready for `commit_sensitive_payroll`.
    pub legs: Vec<SummaryGlLeg>,
    /// Internal `(register_id, leg_kind, leg_index, amount)` links for `pay_gl_subledger_link`.
    pub links: Vec<(PrefixedUlid, &'static str, usize, Money)>,
    /// Signed policy basis reference.
    pub basis_ref: String,
}

/// Builds the anonymous summary GL leg plan for `month` from `(register_id, row, already_posted)`.
pub fn plan_summary_legs(
    ctx: &TenantCtx,
    attrs: &CatalogAttrs,
    profile: &str,
    month: &str,
    ccy: CurrencyCode,
    rows: &[(PrefixedUlid, FiscalYearPayrollRow, bool)],
) -> Result<SummaryPlan> {
    if !ctx.read_sensitive || ctx.visible_direction_ids != "*" {
        return Err(crate::tks::approval::forbidden());
    }
    if month.len() != 7 {
        return Err(invalid("month must be YYYY-MM"));
    }
    let fy = i32::from(
        BusinessDate::parse(&format!("{month}-01"))
            .map_err(invalid)?
            .inner()
            .year(),
    );
    let g = "payroll_summary_profile";
    let (rollup, liab) = (
        attr(attrs, g, profile, "rollup_account")?,
        attr(attrs, g, profile, "payroll_liability_account")?,
    );
    let basis_ref: String = attr(attrs, g, profile, "basis_ref")?.into();
    if attr(attrs, g, profile, "min_k_anonymity")?
        .parse::<usize>()
        .map_err(invalid)?
        != MIN_K_ANONYMITY
    {
        return Err(invalid("min_k_anonymity mismatch"));
    }
    let mut by_m: BTreeMap<&str, Vec<_>> = BTreeMap::new();
    for item in rows {
        let m = item.1.in_period_month.as_str();
        if item.1.org_id != ctx.org_id || m.len() != 7 || !m.starts_with(&month[..5]) {
            return Err(invalid("cross-org or out-of-year row"));
        }
        if m <= month {
            by_m.entry(m).or_default().push(item);
        }
    }
    let (mut router, mut buckets, mut ok) = (StickyPayrollRouter::default(), Vec::new(), true);
    for (m, m_rows) in &by_m {
        let inp: Vec<_> = m_rows
            .iter()
            .map(|(_, r, _)| PayrollAccrualInput {
                org_id: r.org_id.clone(),
                fiscal_year: fy,
                direction_id: r.direction_id.clone(),
                cost_account: r.cost_account.clone(),
                person_id: r.person_id.clone(),
                gross_minor: r.gross_minor,
                is_executive_secret: r.is_executive_secret,
            })
            .collect();
        let res = router.summary_for_egress(&inp);
        if *m == month {
            (buckets, ok) = res;
        }
    }
    let Some(t_rows) = by_m.get(month) else {
        return Ok(SummaryPlan {
            legs: vec![],
            links: vec![],
            basis_ref,
        });
    };
    if !ok {
        return Err(ProblemDetails::from_code(
            "aifina.payroll.summary_pool_identifiable",
            "identifiable pool",
        )
        .with_status(403));
    }
    let (mut unrolled, mut pool_k) = (BTreeMap::new(), 0usize);
    for b in buckets {
        if b.rolled_up && b.direction_id.is_none() {
            pool_k = b.distinct_people;
        } else {
            unrolled.insert((b.direction_id, b.cost_account), b.distinct_people);
        }
    }
    let (mut slot, mut legs, mut links) = (BTreeMap::new(), Vec::new(), Vec::new());
    for (reg_id, r, posted) in t_rows.iter().copied() {
        if *posted {
            continue;
        }
        let k = (r.direction_id.clone(), r.cost_account.clone());
        let (ds, debit, people, rolled) = unrolled
            .get(&k)
            .map_or((None, rollup.into(), pool_k, true), |&n| {
                (k.0, k.1, n, false)
            });
        let amt = Money::new(r.gross_minor, ccy).map_err(invalid)?;
        let sk = (ds.clone(), debit.clone(), rolled);
        let idx = match slot.get(&sk) {
            Some(&i) => i,
            None => {
                let i = legs.len();
                let dir = ds
                    .as_deref()
                    .map(PrefixedUlid::parse)
                    .transpose()
                    .map_err(invalid)?;
                slot.insert(sk, i);
                legs.push(SummaryGlLeg {
                    direction_id: dir,
                    debit_account: debit,
                    credit_account: liab.into(),
                    amount: Money::zero(ccy),
                    distinct_people: people,
                    rolled_up: rolled,
                    is_sensitive: true,
                });
                i
            }
        };
        legs[idx].amount = legs[idx].amount.checked_add(amt).map_err(invalid)?;
        links.push((reg_id.clone(), "SUMMARY_ACCRUAL", idx, amt));
    }
    Ok(SummaryPlan {
        legs,
        links,
        basis_ref,
    })
}
