//! Typed semantic selectors for sealed journal facts.
use crate::domain::journal::invalid;
use aifina_core::{CurrencyCode, JournalEntryId, ProblemDetails};
use serde::Deserialize;
/// Supported journal queries.
#[derive(Clone)]
pub enum JournalQuery {
    /// Financial book month and its current admission epoch.
    Period(crate::domain::coa::BookScope, aifina_core::BusinessDate),
    /// Sealed group containing an entry.
    Entry(JournalEntryId),
    /// Signed account, analysis or correspondence turnover.
    Turnover(CurrencyCode, &'static str),
    /// Certified pre-tax profit reconciliation.
    Profit(CurrencyCode),
}
/// Parse a registered selector.
pub fn query(key: &str, raw: &str) -> Result<Option<JournalQuery>, ProblemDetails> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Entry {
        entry_id: JournalEntryId,
    }
    #[derive(Deserialize)]
    struct Currency {
        currency: CurrencyCode,
    }
    if key == "fin.period_lock" {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Target {
            book_code: crate::domain::coa::BookScope,
            period_date: aifina_core::BusinessDate,
        }
        let target: Target = serde_json::from_str(raw).map_err(invalid)?;
        return Ok(Some(JournalQuery::Period(
            target.book_code,
            target.period_date,
        )));
    }
    if key == "fin.journal_entry" {
        return Ok(Some(JournalQuery::Entry(
            serde_json::from_str::<Entry>(raw)
                .map_err(invalid)?
                .entry_id,
        )));
    }
    let grain = match key {
        "fin.trial_balance" => "account_day",
        "fin.analytic_month" => "analytic_month",
        "fin.correspondence_month" => "corr_month",
        "fin.profit_reconciliation_bridge" => "profit",
        _ => return Ok(None),
    };
    let c = serde_json::from_str::<Currency>(raw)
        .map_err(invalid)?
        .currency;
    Ok(Some(if grain == "profit" {
        JournalQuery::Profit(c)
    } else {
        JournalQuery::Turnover(c, grain)
    }))
}
