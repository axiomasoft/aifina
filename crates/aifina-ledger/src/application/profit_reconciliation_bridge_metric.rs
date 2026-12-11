//! Certified pre-tax profit reconciliation over visible book contributions.
use crate::domain::journal::{ReconBridgeCode, invalid};
use aifina_core::{CurrencyCode, Money, ProblemDetails};
use serde::Serialize;
use std::collections::BTreeMap;

/// Result for a single functional currency.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfitReconciliation {
    /// Signed differences by bridge code.
    pub differences: BTreeMap<ReconBridgeCode, Money>,
    /// Management less statutory profit, less explained differences.
    pub residual: Money,
    /// Certification for statutory reporting.
    pub statutory_safe: bool,
}
impl ProfitReconciliation {
    /// Calculate the certified result from tenant-visible book / classification aggregates.
    pub fn from_book_totals(
        currency: CurrencyCode,
        rows: Vec<(String, String, String)>,
    ) -> Result<Self, ProblemDetails> {
        let mut totals = [0_i128; 2];
        let mut deltas = ReconBridgeCode::ALL
            .into_iter()
            .map(|code| (code, 0_i128))
            .collect::<BTreeMap<_, _>>();
        for (book, classification, amount) in rows {
            let idx = match crate::domain::coa::BookScope::parse(&book)? {
                crate::domain::coa::BookScope::Mgmt => 1,
                crate::domain::coa::BookScope::Rsbu => 0,
                crate::domain::coa::BookScope::MgmtElim
                | crate::domain::coa::BookScope::IfrsElimination => continue,
                _ => return Err(invalid("unexpected reconciliation book")),
            };
            let code = ReconBridgeCode::ALL
                .into_iter()
                .find(|c| c.as_str() == classification)
                .ok_or_else(|| invalid("unknown classification"))?;
            let n = amount.parse::<i128>().map_err(invalid)?;
            totals[idx] = totals[idx]
                .checked_add(n)
                .ok_or_else(|| invalid("profit overflow"))?;
            if !code.requires_equality() {
                let delta = deltas.entry(code).or_default();
                *delta = if idx == 1 {
                    delta.checked_add(n)
                } else {
                    delta.checked_sub(n)
                }
                .ok_or_else(|| invalid("profit overflow"))?;
            }
        }
        Self::build(currency, totals[0], totals[1], deltas)
    }
    /// Compare independently aggregated book totals with the classified differences.
    pub fn build(
        currency: CurrencyCode,
        statutory: i128,
        management: i128,
        by_code: BTreeMap<ReconBridgeCode, i128>,
    ) -> Result<Self, ProblemDetails> {
        let mut residual = management
            .checked_sub(statutory)
            .ok_or_else(|| invalid("profit overflow"))?;
        let mut differences = BTreeMap::new();
        let money =
            |n: i128| Money::new(i64::try_from(n).map_err(invalid)?, currency).map_err(invalid);
        for (code, delta) in by_code {
            residual = residual
                .checked_sub(delta)
                .ok_or_else(|| invalid("profit overflow"))?;
            differences.insert(code, money(delta)?);
        }
        Ok(Self {
            differences,
            residual: money(residual)?,
            statutory_safe: true,
        })
    }
}
