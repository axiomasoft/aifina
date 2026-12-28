//! Dated pack selection and annual decisions over confirmed organization evidence.
use crate::engines::bad_pack;
const WAGE_SLOT: &str = "RU_CATERING_OKVED_56_WAGE";
use aifina_core::{
    BusinessDate, CurrencyCode, OrgId, ProblemDetails, RoundingMode, TenantId, WireMoney,
    div_rounded,
};
use aifina_tax::{
    domain::pack::{Coverage, Manifest, PackData},
    ports::TaxStorePort,
};

/// Resolved limits and provenance of a composed, activated release.
pub struct Policy {
    base_digest: String,
    region_digest: String,
    year: i16,
    region: String,
    income: i64,
    share: i64,
    usn: i64,
    wage: i64,
}
impl Policy {
    /// Inclusive limit on recognized income before a switch.
    pub fn usn_limit(&self) -> i64 {
        self.usn
    }
    /// Resolve exactly one rule for the prior wage year in the signed territory.
    pub fn resolve(
        manifest: &Manifest,
        data: &PackData,
        digest: &str,
        date: BusinessDate,
        region: &str,
    ) -> Option<Self> {
        let year = date.inner().year();
        let wage_date = BusinessDate::new(year.checked_sub(1)?, 12, 31).ok()?;
        if manifest.jurisdiction != "RU"
            || manifest.pack_kind != "regional_overlay"
            || manifest.target_region_code.as_deref() != Some(region)
            || !manifest.populated_slots.contains(WAGE_SLOT)
            || !matches!(
                data.coverage.get(region),
                Some(Coverage::VerifiedRateActive)
            )
        {
            return None;
        }
        let catalog = |k: &str| data.catalog_attrs.get(k)?.get(&year.to_string());
        let attrs = catalog("catering_year")?;
        let mut rules = data.rules.iter().filter(|r| {
            r.rule_code == WAGE_SLOT
                && r.valid_from <= wage_date
                && r.valid_to.is_none_or(|d| wage_date < d)
        });
        let wage = rules.next()?.minimum?;
        if rules.next().is_some()
            || wage.currency != CurrencyCode::RUB
            || wage.minor <= 0
            || attrs.get("rounding")? != "HALF_UP"
        {
            return None;
        }
        let policy = Self {
            base_digest: data.parent.as_ref()?.digest.clone(),
            region_digest: digest.into(),
            year,
            region: region.into(),
            income: attrs.get("income_limit_minor")?.parse().ok()?,
            share: attrs.get("minimum_share_nano")?.parse().ok()?,
            usn: catalog("usn_year")?.get("exemption_minor")?.parse().ok()?,
            wage: wage.minor,
        };
        (policy.income > 0 && policy.usn > 0 && (0..=1_000_000_000).contains(&policy.share))
            .then_some(policy)
    }
}
/// Resolve policy from the tenant's active, publisher-verified install cache.
pub async fn load_policy(
    store: &mut impl TaxStorePort,
    tenant: &TenantId,
    org: &OrgId,
    date: BusinessDate,
    region: &str,
) -> Result<Option<Policy>, ProblemDetails> {
    Ok(load_release(store, tenant, org, date, region)
        .await?
        .map(|(policy, _)| policy))
}
/// Return the selected posting data alongside its resolved annual thresholds.
pub async fn load_release(
    store: &mut impl TaxStorePort,
    tenant: &TenantId,
    org: &OrgId,
    date: BusinessDate,
    region: &str,
) -> Result<Option<(Policy, PackData)>, ProblemDetails> {
    let rows=store.rows("SELECT i.manifest_jcs,i.pack_data_jcs,i.content_sha256 FROM tax_pack_install i JOIN tax_jurisdiction j ON j.id=i.jurisdiction_id WHERE i.tenant_id=$1 AND i.org_id=$2 AND i.status='ACTIVE' AND j.iso_code='RU'",vec![tenant.as_str().into(),org.as_str().into()]).await?;
    let mut selected = None;
    for row in rows {
        let field = |k: &str| row.get(k).ok_or_else(|| bad_pack(k));
        let manifest: Manifest = serde_json::from_str(field("manifest_jcs")?).map_err(bad_pack)?;
        if manifest.target_region_code.as_deref() != Some(region) {
            continue;
        }
        let data = serde_json::from_str(field("pack_data_jcs")?).map_err(bad_pack)?;
        if let Some(policy) =
            Policy::resolve(&manifest, &data, field("content_sha256")?, date, region)
        {
            if selected.is_some() {
                return Ok(None);
            }
            selected = Some((policy, data));
        }
    }
    Ok(selected)
}
/// Filed prior-year evidence from the organization's accounting and RSV records.
pub struct AnnualEvidence {
    /// Evidence owner.
    pub org: OrgId,
    /// Reporting year.
    pub year: i16,
    /// Region used for the RSV benchmark.
    pub region: String,
    /// Confirmed annual income from all activities.
    pub income: WireMoney,
    /// Own production income after own refunds.
    pub own_net: WireMoney,
    /// Average monthly pay from filed section 3.
    pub wage: WireMoney,
    /// Confirmed annual snapshot and filed RSV references respectively.
    pub sources: [String; 2],
}
/// Annual exemption remains independent of either forward date.
#[derive(Debug, Default)]
pub struct Decision {
    /// None means evidence or policy is incomplete.
    pub eligible: Option<bool>,
    /// Date through which the exemption is retained.
    pub valid_through: Option<BusinessDate>,
    /// Conditional on confirmed figures for the following annual assessment.
    pub forecast: Option<BusinessDate>,
    /// Confirmed USN limit crossing for an initially ineligible organization.
    pub switch: Option<BusinessDate>,
    /// Base and regional content hashes in that order.
    pub digests: Option<[String; 2]>,
}
/// Current-year accounting evidence, including the first booked crossing of the USN limit.
pub struct Turnover {
    /// Recognized income from all activities on the economic date.
    pub income: WireMoney,
    /// Date and cumulative USN income at the first crossing.
    pub usn_crossing: Option<(BusinessDate, WireMoney)>,
}
/// Evaluate on the economic date, retaining the first crossing across later closures.
pub fn decide(
    org: &OrgId,
    date: BusinessDate,
    policy: Option<&Policy>,
    evidence: Option<&AnnualEvidence>,
    current: Option<&Turnover>,
) -> Result<Decision, ProblemDetails> {
    let mut d = Decision::default();
    let Some(p) = policy.filter(|p| p.year == date.inner().year()) else {
        return Ok(d);
    };
    d.digests = Some([p.base_digest.clone(), p.region_digest.clone()]);
    let Some(e) = evidence.filter(|e| {
        &e.org == org
            && e.region == p.region
            && e.year.checked_add(1) == Some(p.year)
            && e.sources.iter().all(|s| !s.trim().is_empty())
    }) else {
        return Ok(d);
    };
    let rub = CurrencyCode::RUB;
    let income = e.income.minor_in(rub).map_err(bad_pack)?;
    let own = e.own_net.minor_in(rub).map_err(bad_pack)?;
    let wage = e.wage.minor_in(rub).map_err(bad_pack)?;
    if income <= 0 || wage < 0 {
        return Ok(d);
    }
    let share = div_rounded(
        i128::from(own) * 1_000_000_000,
        i128::from(income),
        RoundingMode::HalfUp,
    )
    .map_err(bad_pack)?;
    let eligible = income <= p.income && share >= i128::from(p.share) && wage >= p.wage;
    d.eligible = Some(eligible);
    let year_end = BusinessDate::new(p.year, 12, 31).map_err(bad_pack)?;
    if eligible {
        d.valid_through = Some(year_end);
        let total = current
            .map(|c| c.income.minor_in(rub))
            .transpose()
            .map_err(bad_pack)?;
        if total.is_some_and(|n| n > p.income) {
            d.forecast = Some(year_end.checked_add_days(1).map_err(bad_pack)?);
        }
    } else if let Some((at, total)) = current.and_then(|c| c.usn_crossing)
        && at.inner().year() == p.year
        && at <= date
        && total.minor_in(rub).map_err(bad_pack)? > p.usn
    {
        let end = at.inner().last_of_month();
        d.switch = Some(
            BusinessDate::new(p.year, end.month(), end.day())
                .and_then(|d| d.checked_add_days(1))
                .map_err(bad_pack)?,
        );
    }
    Ok(d)
}
