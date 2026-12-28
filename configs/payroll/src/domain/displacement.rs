use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{
    BusinessDate, Money, PrefixedUlid, ProblemDetails, RationalRate, RoundingMode,
    apply_rational_rate, div_rounded,
};
use aifina_ports::ports::payroll::adjustment::{CatalogAttributes, Revision, TimeEvent};
use serde::Deserialize;

use super::{M1PayrollLiteCalculator, SalaryProrationInput, invalid, payroll_err};

pub(crate) type Attributes = BTreeMap<String, String>;
pub(crate) type Owners = Vec<(TimeEvent, Vec<PrefixedUlid>)>;
pub(crate) type Totals = BTreeMap<(String, String), (Money, i64)>;

pub(crate) fn attr<'a>(row: &'a Attributes, key: &str) -> Result<&'a str, ProblemDetails> {
    row.get(key)
        .map(String::as_str)
        .ok_or_else(|| invalid(format!("missing {key}")))
}
pub(crate) fn rounding(row: &Attributes, key: &str) -> Result<RoundingMode, ProblemDetails> {
    let value = serde::de::value::StrDeserializer::<serde::de::value::Error>::new(attr(row, key)?);
    RoundingMode::deserialize(value).map_err(invalid)
}
pub(crate) fn group<'a>(
    catalog: &'a CatalogAttributes,
    name: &str,
) -> Result<&'a BTreeMap<String, Attributes>, ProblemDetails> {
    catalog
        .get(name)
        .filter(|g| !g.is_empty())
        .ok_or_else(|| invalid(format!("missing rule group {name}")))
}
struct Component<'a> {
    attributes: &'a Attributes,
    key: &'a str,
    group: &'a str,
    bases: Vec<&'a str>,
    rounding: RoundingMode,
    minimum: i64,
    coefficient: bool,
}
struct Supplement<'a> {
    statutory: i64,
    excess: Option<(&'a str, i64)>,
}
impl Component<'_> {
    fn supplement(
        &self,
        base: i64,
        rate: RationalRate,
        district: Option<&Attributes>,
    ) -> Result<Supplement<'_>, ProblemDetails> {
        let numerator = if self.coefficient {
            rate.num()
                .checked_sub(rate.den())
                .ok_or_else(|| invalid("invalid coefficient"))?
        } else {
            rate.num()
        };
        if i128::from(numerator) * 10_000 < i128::from(self.minimum) * i128::from(rate.den()) {
            return Err(invalid("contract rate below signed minimum"));
        }
        let rate = RationalRate::new(numerator, rate.den()).map_err(invalid)?;
        let contractual = apply_rational_rate(base, rate, self.rounding).map_err(invalid)?;
        if let (Some(district), Some(key)) = (district, self.attributes.get("district_cap")) {
            let cap: i64 = attr(district, key)?.parse().map_err(invalid)?;
            let baseline = if self.coefficient { 10_000 } else { 0 };
            let cap = cap
                .checked_sub(baseline)
                .filter(|v| *v >= 0)
                .ok_or_else(|| invalid("invalid district cap"))?;
            let limit = RationalRate::new(cap, 10_000).map_err(invalid)?;
            let statutory =
                contractual.min(apply_rational_rate(base, limit, self.rounding).map_err(invalid)?);
            return Ok(Supplement {
                statutory,
                excess: Some((
                    attr(self.attributes, "excess_component")?,
                    contractual - statutory,
                )),
            });
        }
        Ok(Supplement {
            statutory: contractual,
            excess: None,
        })
    }
}
struct EventRule<'a> {
    priority: u16,
    component: &'a str,
    reschedules: &'a str,
}
pub(crate) struct Rules<'a> {
    catalog: &'a CatalogAttributes,
    ordered: Vec<Component<'a>>,
    events: BTreeMap<&'a str, EventRule<'a>>,
}
impl<'a> Rules<'a> {
    pub(crate) fn load(catalog: &'a CatalogAttributes) -> Result<Self, ProblemDetails> {
        let mut pending = BTreeMap::new();
        for row in group(catalog, "payroll_components")?.values() {
            let key = attr(row, "component_key")?;
            if pending.contains_key(key) {
                return Err(invalid(format!("duplicate component {key}")));
            }
            let raw = attr(row, "base_component_keys")?;
            let bases: Vec<_> = if raw.is_empty() {
                vec![]
            } else {
                raw.split(',').collect()
            };
            let minimum = attr(row, "minimum_bps")?.parse().map_err(invalid)?;
            let group = attr(row, "group")?;
            if key.is_empty()
                || group.is_empty()
                || minimum < 0
                || bases.iter().collect::<BTreeSet<_>>().len() != bases.len()
            {
                return Err(invalid(
                    "invalid component key, group, minimum or duplicate base",
                ));
            }
            pending.insert(
                key,
                Component {
                    attributes: row,
                    key,
                    group,
                    bases,
                    minimum,
                    coefficient: match attr(row, "rate_kind")? {
                        "coefficient" => true,
                        "supplement" => false,
                        kind => return Err(invalid(kind)),
                    },
                    rounding: rounding(row, "rounding")?,
                },
            );
        }
        for rule in pending.values() {
            if rule.attributes.contains_key("district_cap")
                && !pending.contains_key(attr(rule.attributes, "excess_component")?)
            {
                return Err(invalid("unknown district excess component"));
            }
        }
        let mut known = BTreeSet::new();
        let mut ordered = Vec::new();
        while !pending.is_empty() {
            let key = pending
                .values()
                .find(|r| {
                    r.bases.iter().all(|k| known.contains(k))
                        && !pending.values().any(|origin| {
                            origin
                                .attributes
                                .get("excess_component")
                                .is_some_and(|target| target == r.key)
                        })
                })
                .ok_or_else(|| invalid("unknown or cyclic component base"))?
                .key;
            ordered.push(pending.remove(key).ok_or_else(|| invalid(key))?);
            known.insert(key);
        }
        let mut events = BTreeMap::new();
        let event_rows = group(catalog, "payroll_events")?;
        for (key, row) in event_rows {
            let component = attr(row, "component")?;
            let reschedules = attr(row, "reschedules")?;
            if !component.is_empty()
                && !ordered
                    .iter()
                    .any(|r| r.key == component && r.bases.is_empty())
                || !reschedules.is_empty() && !event_rows.contains_key(reschedules)
            {
                return Err(invalid("unknown event component or displaced leave kind"));
            }
            events.insert(
                key.as_str(),
                EventRule {
                    priority: attr(row, "priority")?.parse().map_err(invalid)?,
                    component,
                    reschedules,
                },
            );
        }
        Ok(Self {
            catalog,
            ordered,
            events,
        })
    }

    pub(crate) fn calculate(
        &self,
        revision: &Revision<'_>,
    ) -> Result<(Totals, Owners), ProblemDetails> {
        let mut shifts = revision.schedule.to_vec();
        shifts.sort_by_key(|(date, span)| (*date, span.start, span.end));
        let mut by_date: BTreeMap<BusinessDate, Vec<_>> = BTreeMap::new();
        for event in revision.events {
            let (date, span) = &event.shift;
            let rule = self
                .events
                .get(event.kind.as_str())
                .ok_or_else(|| invalid(&event.kind))?;
            if span.is_empty() || span.end > 1440 {
                return Err(invalid("invalid event minutes"));
            }
            by_date.entry(*date).or_default().push((event, rule));
        }
        let mut worked = BTreeMap::<&str, i64>::new();
        let mut owners = Owners::new();
        let mut previous = None;
        for (date, span) in &shifts {
            if previous.is_some_and(|(d, end)| d == *date && end > span.start)
                || span.is_empty()
                || span.end > 1440
                || !date.to_string().starts_with(revision.revision.2)
            {
                return Err(invalid("invalid or overlapping scheduled shift"));
            }
            previous = Some((*date, span.end));
            let candidates = by_date.get(date).map(Vec::as_slice).unwrap_or_default();
            let mut cuts = BTreeSet::from([span.start, span.end]);
            for (event, _) in candidates {
                let interval = &event.shift.1;
                cuts.extend(
                    [interval.start, interval.end]
                        .into_iter()
                        .filter(|v| span.contains(v)),
                );
            }
            let cuts: Vec<_> = cuts.into_iter().collect();
            for pair in cuts.windows(2) {
                let covering = || {
                    candidates
                        .iter()
                        .filter(|(e, _)| e.shift.1.contains(&pair[0]))
                };
                let Some(&(winner, rule)) = covering().max_by_key(|(_, r)| r.priority) else {
                    continue;
                };
                if covering().any(|(e, r)| {
                    r.priority == rule.priority
                        && (e.source != winner.source || e.kind != winner.kind)
                }) {
                    return Err(payroll_err(
                        "aifina.payroll.conflicting_events",
                        "incompatible top-priority events",
                        409,
                    ));
                }
                let displaced: BTreeSet<_> = covering()
                    .filter(|(e, _)| e.kind == rule.reschedules)
                    .map(|(e, _)| e.source.clone())
                    .collect();
                let mut claim = winner.clone();
                claim.shift.1 = pair[0]..pair[1];
                owners.push((claim, displaced.into_iter().collect()));
                if !rule.component.is_empty() {
                    let cumulative = |minute| {
                        div_rounded(
                            i128::from(minute - span.start) * 1000,
                            i128::from(span.end - span.start),
                            RoundingMode::HalfUp,
                        )
                        .map_err(invalid)
                    };
                    let units = i64::try_from(cumulative(pair[1])? - cumulative(pair[0])?)
                        .map_err(invalid)?;
                    let total = worked.entry(rule.component).or_default();
                    *total = total
                        .checked_add(units)
                        .ok_or_else(|| invalid("worked time overflow"))?;
                }
            }
        }
        let scheduled = i64::try_from(shifts.len())
            .map_err(invalid)?
            .checked_mul(1000)
            .ok_or_else(|| invalid("schedule overflow"))?;
        let totals = self.amounts(revision, scheduled, &worked)?;
        Ok((totals, owners))
    }

    fn amounts(
        &self,
        revision: &Revision<'_>,
        scheduled: i64,
        worked: &BTreeMap<&str, i64>,
    ) -> Result<Totals, ProblemDetails> {
        let mut values = BTreeMap::new();
        let mut totals = Totals::new();
        if revision.supplements.keys().any(|k| {
            !self
                .ordered
                .iter()
                .any(|r| r.key == k && !r.bases.is_empty())
        }) {
            return Err(invalid("unknown contractual supplement"));
        }
        let mut excess = BTreeMap::<&str, i64>::new();
        // A district cap splits the contractual rate on the same surviving bases.
        // Resolve excess before evaluating components that depend on the local supplement.
        let district = revision
            .district
            .map(|key| {
                group(self.catalog, "payroll_districts")?
                    .get(key)
                    .ok_or_else(|| invalid("unknown payroll district"))
            })
            .transpose()?;
        for rule in &self.ordered {
            let units = worked.get(rule.key).copied().unwrap_or_default();
            let zero = Money::zero(revision.salary.currency);
            let amount = if rule.bases.is_empty() && scheduled > 0 {
                M1PayrollLiteCalculator::calculate_salary_proration(&SalaryProrationInput {
                    monthly_salary: revision.salary,
                    scheduled_units: scheduled,
                    worked_units_first_half: 0,
                    worked_units_total: units,
                    rounding: rule.rounding,
                })?
                .monthly_gross
            } else if let Some(rate) = revision.supplements.get(rule.key) {
                let base = rule.bases.iter().try_fold(0i128, |sum, key| {
                    sum.checked_add(i128::from(*values.get(key).ok_or_else(|| invalid(key))?))
                        .ok_or_else(|| invalid("base overflow"))
                })?;
                let base = i64::try_from(base).map_err(invalid)?;
                let supplement = rule.supplement(base, *rate, district)?;
                if let Some((local, delta)) = supplement.excess {
                    let carried = excess.entry(local).or_default();
                    *carried = carried
                        .checked_add(delta)
                        .ok_or_else(|| invalid("district excess overflow"))?;
                }
                Money::new(supplement.statutory, zero.currency).map_err(invalid)?
            } else {
                zero
            };
            let extra = Money::new(excess.remove(rule.key).unwrap_or_default(), zero.currency)
                .map_err(invalid)?;
            let amount = amount.checked_add(extra).map_err(invalid)?;
            values.insert(rule.key, amount.minor);
            totals.insert((rule.key.into(), rule.group.into()), (amount, units));
        }
        if !excess.is_empty() {
            return Err(invalid("unknown or unordered excess component"));
        }
        Ok(totals)
    }
}
