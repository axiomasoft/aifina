//! Reciprocal rank fusion over two human-confirmed, account-scoped memory lists.
use aifina_core::{OrgId, PartyId, PrefixedUlid};
use aifina_ports::scenario::CategorizationMemory;
use std::collections::BTreeMap;

/// Rank confirmed categories by counterparty history and by normalized purpose.
pub struct TenantCategorizationMemoryRrf;
impl TenantCategorizationMemoryRrf {
    /// Returns integer RRF scores in descending order with lexical ties.
    pub fn rank<'a>(
        org: &OrgId,
        account: &PrefixedUlid,
        party: &PartyId,
        purpose: &str,
        rows: &'a [CategorizationMemory],
    ) -> Vec<(&'a str, i64)> {
        let mut channels = [BTreeMap::new(), BTreeMap::new()];
        for row in rows
            .iter()
            .filter(|r| &r.org_id == org && &r.account_id == account && r.confirmed_count > 0)
        {
            for (list, matches) in channels.iter_mut().zip([
                &row.party_id == party,
                !purpose.is_empty() && row.purpose_key == purpose,
            ]) {
                if matches {
                    *list.entry(row.category.as_str()).or_insert(0_u128) +=
                        u128::from(row.confirmed_count);
                }
            }
        }
        let mut scores = BTreeMap::new();
        for list in channels {
            let mut ranked: Vec<_> = list.into_iter().collect();
            ranked.sort_by_key(|(category, count)| (std::cmp::Reverse(*count), *category));
            for ((category, _), denominator) in ranked.into_iter().zip(61_i64..) {
                let score = 1_000_000_000 / denominator;
                *scores.entry(category).or_insert(0) += score;
            }
        }
        let mut result: Vec<_> = scores.into_iter().collect();
        result.sort_by_key(|(category, score)| (std::cmp::Reverse(*score), *category));
        result
    }
}
