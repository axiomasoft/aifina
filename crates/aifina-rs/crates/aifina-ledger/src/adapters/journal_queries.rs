//! Typed semantic selectors for sealed journal and period routing facts.
use super::settlement_queries::{CreatedCursor, PageSize};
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
    VatRegister(VatRegisterFilter),
    /// Persisted lot lineage edges for one stock lot.
    LotLineage(PrefixedUlid),
    /// Sealed group containing an entry.
    Entry(JournalEntryId),
    /// Signed account, analysis or correspondence turnover.
    Turnover(CurrencyCode, &'static str),
    /// Certified pre-tax profit reconciliation.
    Profit(CurrencyCode),
}

/// Filter of `fin.vat_register`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VatRegisterFilter {
    /// Optional source document filter.
    #[serde(default)]
    pub document_id: Option<DocumentId>,
    /// Optional VAT quarter filter (`YYYY-Q1..Q4`).
    #[serde(default)]
    pub vat_period: Option<String>,
    /// Page size; absent returns every row (keyset paging is opt-in).
    #[serde(default)]
    pub page_size: Option<PageSize>,
    /// `nextCursor` of the previous page.
    #[serde(default)]
    pub cursor: Option<CreatedCursor>,
}

impl VatRegisterFilter {
    /// Chooses the query variant for the supplied filters.
    #[must_use]
    pub const fn access(&self) -> VatRegisterAccess {
        if self.document_id.is_some() {
            VatRegisterAccess::ByDocument
        } else if self.vat_period.is_some() {
            VatRegisterAccess::ByPeriod
        } else {
            VatRegisterAccess::Scan
        }
    }
}

/// Index path of a `fin.vat_register` read. The most selective supplied filter drives an indexed
/// equality; the other filter stays a residual check on the narrowed rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VatRegisterAccess {
    /// Rows of one source document (unique key led by `org_id, source_document_id`).
    ByDocument,
    /// Rows of one VAT quarter in creation order (`fin_vat_register_period_idx`).
    ByPeriod,
    /// Every register row of the organization.
    Scan,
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
            let filter: VatRegisterFilter = serde_json::from_str(raw).map_err(invalid)?;
            if filter.cursor.is_some() && filter.page_size.is_none() {
                return Err(invalid("cursor requires pageSize"));
            }
            return Ok(Some(JournalQuery::VatRegister(filter)));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_most_selective_vat_register_filter_drives_the_query() -> Result<(), ProblemDetails> {
        let access = |json: &str| match query("fin.vat_register", json)? {
            Some(JournalQuery::VatRegister(f)) => Ok(f.access()),
            _ => Err(invalid("vat register filter")),
        };
        assert_eq!(
            access(r#"{"documentId":"doc_01J0000000000000000000000A","vatPeriod":"2026-Q1"}"#)?,
            VatRegisterAccess::ByDocument
        );
        assert_eq!(
            access(r#"{"vatPeriod":"2026-Q1","pageSize":50}"#)?,
            VatRegisterAccess::ByPeriod
        );
        assert_eq!(access("{}")?, VatRegisterAccess::Scan);
        assert!(access(r#"{"pageSize":0}"#).is_err());
        assert!(access(r#"{"pageSize":1,"cursor":"nope"}"#).is_err());
        assert!(access(r#"{"cursor":"0|vat_01J0000000000000000000000A"}"#).is_err());
        Ok(())
    }
}
