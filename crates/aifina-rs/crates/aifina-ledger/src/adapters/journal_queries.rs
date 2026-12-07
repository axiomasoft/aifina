//! Typed semantic selectors for sealed journal and period routing facts.
use crate::domain::journal::invalid;
use aifina_core::{CurrencyCode, DocumentId, JournalEntryId, PrefixedUlid, ProblemDetails};
use serde::Deserialize;

/// Supported journal and period read views.
#[derive(Clone)]
pub enum JournalQuery {
    /// Financial book month and its current admission epoch.
    Period(crate::domain::coa::BookScope, aifina_core::BusinessDate),
    /// Tax regime period lock and filing snapshot evidence.
    TaxPeriod(String, String),
    /// Persisted prior-year amendment deltas and snapshot links for a document.
    AmendedDeltas(DocumentId),
    /// Persisted VAT register rows filtered by document and/or quarter.
    VatRegister {
        /// Optional source document filter.
        document_id: Option<DocumentId>,
        /// Optional VAT quarter filter (`YYYY-Q1..Q4`).
        vat_period: Option<String>,
    },
    /// Persisted lot lineage edges for one stock lot.
    LotLineage(PrefixedUlid),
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
    match key {
        "fin.period_lock" => {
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
        "fin.tax_period_lock" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct Target {
                tax_regime: String,
                period_id: String,
            }
            let target: Target = serde_json::from_str(raw).map_err(invalid)?;
            return Ok(Some(JournalQuery::TaxPeriod(
                target.tax_regime,
                target.period_id,
            )));
        }
        "fin.tax_amended_delta" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct Target {
                source_document_id: DocumentId,
            }
            let target: Target = serde_json::from_str(raw).map_err(invalid)?;
            return Ok(Some(JournalQuery::AmendedDeltas(target.source_document_id)));
        }
        "fin.vat_register" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct Target {
                document_id: Option<DocumentId>,
                vat_period: Option<String>,
            }
            let target: Target = serde_json::from_str(raw).map_err(invalid)?;
            return Ok(Some(JournalQuery::VatRegister {
                document_id: target.document_id,
                vat_period: target.vat_period,
            }));
        }
        "fin.lot_lineage" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct Target {
                lot_id: PrefixedUlid,
            }
            let target: Target = serde_json::from_str(raw).map_err(invalid)?;
            return Ok(Some(JournalQuery::LotLineage(target.lot_id)));
        }
        "fin.journal_entry" => {
            return Ok(Some(JournalQuery::Entry(
                serde_json::from_str::<Entry>(raw)
                    .map_err(invalid)?
                    .entry_id,
            )));
        }
        _ => {}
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
