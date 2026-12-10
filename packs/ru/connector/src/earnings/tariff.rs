//! Resolve annual and employer-elected monthly contribution tiers from the active release.
use super::accrual::{Result, invalid};
use aifina_core::{BusinessDate, Money, RationalRate, RoundingMode};
use aifina_tax::domain::pack::PackData;
use serde::Deserialize;
use std::collections::BTreeMap;

pub(super) struct Schedule {
    pub(super) bands: Vec<(Money, RationalRate)>,
    pub(super) tail: RationalRate,
    pub(super) rounding: RoundingMode,
}
#[derive(Deserialize)]
struct Rate {
    rate_num: i64,
    rate_den: i64,
    rounding_mode: RoundingMode,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Limits {
    epb_unified_minor: Money,
    sme_slice15_mrot_minor: Money,
}

pub(super) fn resolve(
    pack: &PackData,
    date: BusinessDate,
    profile: &str,
    ytd: Money,
    mtd: i64,
) -> Result<Schedule> {
    let row = pack
        .catalog_attrs
        .get("earnings_tariffs")
        .and_then(|r| r.get(&date.inner().year().to_string()))
        .ok_or_else(|| invalid("missing annual contribution schedule"))?;
    let limits: Limits = serde_json::from_str(
        row.get("amounts")
            .ok_or_else(|| invalid("missing contribution limits"))?,
    )
    .map_err(invalid)?;
    let rates: BTreeMap<String, Rate> = serde_json::from_str(
        row.get("rates")
            .ok_or_else(|| invalid("missing contribution rates"))?,
    )
    .map_err(invalid)?;
    let rate = |name: &str| {
        rates
            .get(name)
            .ok_or_else(|| invalid("unknown contribution rate"))
    };
    let (base, tail) = match profile {
        "general" | "eligible_sme" => ("general", "general_above_limit"),
        "it" => ("it", "it_above_limit"),
        _ => return Err(invalid("unknown elected contribution tariff")),
    };
    let rounding = rate(base)?.rounding_mode;
    let ratio = |name| {
        let r = rate(name)?;
        if r.rounding_mode != rounding || r.rate_num < 0 {
            return Err(invalid("invalid tier rounding or rate"));
        }
        RationalRate::new(r.rate_num, r.rate_den).map_err(invalid)
    };
    let epb = limits.epb_unified_minor;
    let threshold = limits.sme_slice15_mrot_minor;
    if epb.currency != ytd.currency
        || threshold.currency != ytd.currency
        || mtd < 0
        || ytd.minor < mtd
        || epb.minor <= 0
        || threshold.minor <= 0
    {
        return Err(invalid("invalid contribution base or limit"));
    }
    let mut bands = vec![(epb, ratio(base)?)];
    let mut tail = ratio(tail)?;
    if profile == "eligible_sme" {
        let boundary = ytd
            .minor
            .checked_add((threshold.minor - mtd).max(0))
            .ok_or_else(|| invalid("monthly threshold overflow"))?;
        bands.retain(|(end, _)| end.minor < boundary);
        if boundary > 0 {
            bands.push((
                Money::new(boundary, ytd.currency).map_err(invalid)?,
                if boundary <= epb.minor {
                    ratio(base)?
                } else {
                    tail
                },
            ));
        }
        tail = ratio("eligible_sme_above_monthly_slice")?;
    }
    Ok(Schedule {
        bands,
        tail,
        rounding,
    })
}
