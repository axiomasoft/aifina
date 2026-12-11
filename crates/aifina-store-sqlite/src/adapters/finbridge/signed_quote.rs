//! Bind a committed VAT leg to the unique effective rule in its signed pack.
use super::{BTreeMap, Result, invalid};
use aifina_core::{BusinessDate, TaxId};
use aifina_tax::domain::{
    pack::PackData,
    quote::{Leg, Quote, Rule, rule_hash},
};

pub(super) fn matched_rule<'a>(
    pack: &PackData,
    date: BusinessDate,
    terms: &'a BTreeMap<TaxId, Rule>,
    quote: &'a Quote,
    event_hash: &str,
) -> Result<(&'a Leg, &'a Rule)> {
    let [leg] = quote.legs.as_slice() else {
        return Err(invalid("expected one committed VAT leg"));
    };
    let rule = terms
        .get(&leg.rule_id)
        .ok_or_else(|| invalid("missing matched VAT rule"))?;
    let dated = pack
        .rules
        .iter()
        .filter(|r| r.valid_from <= date && r.valid_to.is_none_or(|end| date < end));
    let mut by_code = dated.clone().filter(|r| r.rule_code == rule.rule_code);
    let signed = by_code
        .next()
        .ok_or_else(|| invalid("matched VAT rule absent on posting date"))?;
    if by_code.next().is_some()
        || rule_hash([signed])? != rule_hash([rule])?
        || rule_hash(dated)? != quote.rule_snapshot_hash
        || rule_hash(terms.values())? != quote.rule_snapshot_hash
        || quote.rule_snapshot_hash != event_hash
    {
        return Err(invalid(
            "committed VAT terms differ from effective signed rules",
        ));
    }
    Ok((leg, rule))
}
