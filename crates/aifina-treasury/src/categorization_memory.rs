//! Account-scoped reciprocal rank fusion over confirmed bank history.
use aifina_core::{OrgId, PartyId, PrefixedUlid};
use aifina_ports::scenario::CategorizationMemory;
use serde::{Deserialize, Serialize};
use std::{cmp::Reverse, collections::BTreeMap};

/// Pinned 512-dimensional projection, rounded to the nearest integer at scale 1024.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Embedding {
    model_revision: String,
    values: Vec<i16>,
}

impl Embedding {
    /// Model and revision of both the stored projection and the query.
    pub const MODEL: &str = "Qwen3-Embedding-0.6B@97b0c614be4d77ee51c0cef4e5f07c00f9eb65b3";

    /// Validate before binding a vector to either backend.
    pub fn projection(&self) -> Result<&[i16], &'static str> {
        if self.model_revision != Self::MODEL {
            return Err("unsupported embedding revision");
        }
        check_norm(&self.values)?;
        Ok(&self.values)
    }

    /// Signed little-endian SQLite projection. Even 512 full-range i16
    /// products fit i64. Normalized inputs are also exact in pgvector halfvec.
    pub fn similarity(&self, bytes: &[u8]) -> Result<i64, &'static str> {
        if bytes.len() != 1024 {
            return Err("expected 1024 embedding bytes");
        }
        let stored: [i16; 512] =
            std::array::from_fn(|i| i16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]));
        check_norm(&stored)?;
        Ok(self
            .projection()?
            .iter()
            .zip(stored)
            .map(|(&a, b)| i64::from(a) * i64::from(b))
            .sum())
    }
}

fn check_norm(values: &[i16]) -> Result<(), &'static str> {
    // Rounding moves a unit vector by at most sqrt(512)/2 scale units.
    if values.len() != 512
        || !(1012_i64.pow(2)..=1036_i64.pow(2))
            .contains(&values.iter().map(|&v| i64::from(v).pow(2)).sum())
    {
        return Err("expected a normalized 512-element projection");
    }
    Ok(())
}

fn normalized(purpose: &str) -> String {
    purpose
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Rank confirmed categories by counterparty history, normalized purpose and similarity.
pub struct TenantCategorizationMemoryRrf;
impl TenantCategorizationMemoryRrf {
    /// Lexical history remains usable without an embedding.
    pub fn rank<'a>(
        org: &OrgId,
        account: &PrefixedUlid,
        party: &PartyId,
        purpose: &str,
        rows: &'a [CategorizationMemory],
    ) -> Vec<(&'a str, i64)> {
        Self::hybrid(org, account, party, purpose, rows.iter().map(|r| (r, None)))
    }

    /// Each category earns at most one vote per channel. Its closest
    /// confirmed example determines its semantic rank.
    pub fn hybrid<'a>(
        org: &OrgId,
        account: &PrefixedUlid,
        party: &PartyId,
        purpose: &str,
        rows: impl IntoIterator<Item = (&'a CategorizationMemory, Option<i64>)>,
    ) -> Vec<(&'a str, i64)> {
        let purpose = normalized(purpose);
        let mut channels = [BTreeMap::new(), BTreeMap::new(), BTreeMap::new()];
        for (row, similarity) in rows {
            if &row.org_id != org || &row.account_id != account || row.confirmed_count == 0 {
                continue;
            }
            let category = row.category.as_str();
            if &row.party_id == party {
                *channels[0].entry(category).or_insert(0_i128) += i128::from(row.confirmed_count);
            }
            if !purpose.is_empty() && normalized(&row.purpose_key) == purpose {
                *channels[1].entry(category).or_default() += i128::from(row.confirmed_count);
            }
            if let Some(dot) = similarity {
                let best = channels[2].entry(category).or_insert(i128::MIN);
                *best = (*best).max(i128::from(dot));
            }
        }
        let mut scores = BTreeMap::new();
        for list in channels {
            let mut ranked: Vec<_> = list.into_iter().collect();
            ranked.sort_by_key(|(category, count)| (Reverse(*count), *category));
            for ((category, _), denominator) in ranked.into_iter().zip(61_i64..) {
                *scores.entry(category).or_insert(0) += 1_000_000_000 / denominator;
            }
        }
        let mut result: Vec<_> = scores.into_iter().collect();
        result.sort_by_key(|(category, score)| (Reverse(*score), *category));
        result
    }
}
