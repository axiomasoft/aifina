use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{BusinessDate, Money, PrefixedUlid, ProblemDetails};
use aifina_ports::ports::payroll::adjustment::{
    AdjustmentEffects, AdjustmentSnapshot, RegisterDelta, Revision,
};

use super::{displacement::Rules, invalid};

pub(crate) fn calculate(
    snapshot: &AdjustmentSnapshot<'_>,
    revision: &Revision<'_>,
    rules: &Rules<'_>,
) -> Result<AdjustmentEffects, ProblemDetails> {
    let (source, posting, economic) = revision.revision;
    for month in [posting, economic] {
        BusinessDate::parse(&format!("{month}-01")).map_err(invalid)?;
    }
    if posting < economic || revision.salary.minor < 0 {
        return Err(invalid("invalid correction period or salary"));
    }
    let (totals, owners) = rules.calculate(revision)?;
    let mut differences: BTreeMap<_, (i128, i128, Option<&PrefixedUlid>)> = totals
        .into_iter()
        .map(|(key, (amount, time))| (key, (amount.minor.into(), time.into(), None)))
        .collect();
    let mut seen = BTreeSet::new();
    for (currency, row) in revision.history {
        if row.employment_id != snapshot.employment.id
            || row.person_id != snapshot.employment.person_id
        {
            return Err(invalid("foreign register layer"));
        }
        if *currency != revision.salary.currency || row.for_period_month != economic {
            continue;
        }
        if row.in_period_month.as_str() > posting || !seen.insert(&row.id) {
            return Err(invalid("duplicate or future register layer"));
        }
        let (amount, time, latest) = differences
            .entry((row.component_code.clone(), row.pit_base_group.clone()))
            .or_default();
        *amount = amount
            .checked_sub(i128::from(row.amount_minor))
            .ok_or_else(|| invalid("register amount overflow"))?;
        *time = time
            .checked_sub(i128::from(row.worked_days_milli))
            .ok_or_else(|| invalid("register time overflow"))?;
        *latest = Some(&row.id);
    }
    let mut deltas = Vec::new();
    for ((component, group), (amount, time, latest)) in differences {
        if amount != 0 || time != 0 {
            deltas.push(RegisterDelta {
                component,
                group,
                amount: Money::new(
                    i64::try_from(amount).map_err(invalid)?,
                    revision.salary.currency,
                )
                .map_err(invalid)?,
                worked_milli: i64::try_from(time).map_err(invalid)?,
                predecessor: latest.cloned(),
            });
        }
    }
    Ok(AdjustmentEffects::Retro {
        revision: (source.clone(), posting.into(), economic.into()),
        deltas,
        owners,
    })
}
