//! Signed rollup contributions computed solely from sealed lines and explicit pairs.
use crate::domain::journal::JournalLine;
use crate::domain::{
    coa::LegSide,
    journal::{PostingGroup, invalid},
};
use aifina_core::{PrefixedUlid, ProblemDetails, canonicalize_jcs_bytes};
use std::collections::BTreeMap;

/// A rollup key carries the period, account identity and analysis or correspondence grain.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct RollupKey {
    /// Physical projection.
    pub grain: Grain,
    /// Functional currency of this projection.
    pub currency: aifina_core::CurrencyCode,
    /// Book code.
    pub book: crate::domain::coa::BookScope,
    /// Day or month.
    pub period: String,
    /// Account version (debit endpoint for correspondence).
    pub account: PrefixedUlid,
    /// Analytic digest or credit endpoint.
    pub slice: String,
}
/// Physical projection grain.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Grain {
    /// Account/day.
    AccountDay,
    /// Account and analytic slice/month.
    AnalyticMonth,
    /// Explicit correspondence/month.
    CorrMonth,
}
/// Checked incremental and full-rebuild calculations.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct RollupProjectionBuilder {
    /// Signed debit and credit turnover. Exact cancellation removes the empty bucket.
    pub totals: BTreeMap<RollupKey, [i128; 2]>,
}
impl RollupProjectionBuilder {
    /// Apply one sealed group in functional currency.
    pub fn apply(&mut self, group: &PostingGroup) -> Result<(), ProblemDetails> {
        let date = group.occurred_on.to_string();
        let month = &date[..7];
        for entry in &group.entries {
            for line in &entry.lines {
                let leg = &line.leg;
                let hash = analytic_slice(line)?;
                let side = usize::from(leg.side == LegSide::Credit);
                for (grain, period, slice) in [
                    (Grain::AccountDay, date.as_str(), String::new()),
                    (Grain::AnalyticMonth, month, hash),
                ] {
                    self.add(
                        RollupKey {
                            grain,
                            book: entry.book_code,
                            currency: group.functional_currency,
                            period: period.into(),
                            account: leg.account_version_id.clone(),
                            slice,
                        },
                        side,
                        leg.base_amount.minor,
                    )?;
                }
            }
            for pair in &entry.pairs {
                let endpoint = |n: u16| {
                    usize::from(n)
                        .checked_sub(1)
                        .and_then(|i| entry.lines.get(i))
                        .map(|l| l.leg.account_version_id.clone())
                        .ok_or_else(|| invalid("missing rollup endpoint"))
                };
                self.add(
                    RollupKey {
                        grain: Grain::CorrMonth,
                        book: entry.book_code,
                        currency: group.functional_currency,
                        period: month.into(),
                        account: endpoint(pair.debit_line_no)?,
                        slice: endpoint(pair.credit_line_no)?.to_string(),
                    },
                    0,
                    pair.base_amount.minor,
                )?;
            }
        }
        Ok(())
    }
    fn add(&mut self, key: RollupKey, side: usize, amount: i64) -> Result<(), ProblemDetails> {
        let row = self.totals.entry(key.clone()).or_default();
        row[side] = row[side]
            .checked_add(i128::from(amount))
            .ok_or_else(|| invalid("turnover overflow"))?;
        if *row == [0, 0] {
            self.totals.remove(&key);
        }
        Ok(())
    }
    /// Recompute all cubes from the same immutable facts.
    pub fn rebuild_from_genesis<'a>(
        groups: impl IntoIterator<Item = &'a PostingGroup>,
    ) -> Result<Self, ProblemDetails> {
        let mut builder = Self::default();
        for group in groups {
            builder.apply(group)?;
        }
        Ok(builder)
    }
}
/// Digest the complete analytic identity, including transaction currency.
pub fn analytic_slice(line: &JournalLine) -> Result<String, ProblemDetails> {
    let leg = &line.leg;
    let value = (
        &leg.hot_slots,
        &leg.extra_dims,
        &line.dimension_set_id,
        leg.amount.currency,
    );
    Ok(
        blake3::hash(&canonicalize_jcs_bytes(&value).map_err(invalid)?)
            .to_hex()
            .to_string(),
    )
}
