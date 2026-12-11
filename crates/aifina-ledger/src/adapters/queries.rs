//! Typed selectors shared by native and server read routes.
use crate::adapters::coa::CoaQuery;
use crate::domain::balance::Resource;
use aifina_core::{
    BusinessDate, CurrencyCode, CustomRecordId, DocumentId, PartyId, PrefixedUlid, ProblemDetails,
    domain::temporal::TemporalSlice,
};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DirectionTreeFilters {
    id: PrefixedUlid,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentFilters {
    doc_id: DocumentId,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartyFilters {
    party_id: PartyId,
    slice: TemporalSlice,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InformationFilters {
    resource_id: PrefixedUlid,
    slice: TemporalSlice,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BalanceFilters {
    resource: Resource,
    date: BusinessDate,
    direction_id: PrefixedUlid,
    currency: CurrencyCode,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CustomFilters {
    id: CustomRecordId,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StudioFilters {
    module_key: String,
    report_key: Option<String>,
}

/// Read explicitly registered with the metadata store.
#[derive(Clone)]
pub enum MetadataQuery {
    /// Active descendants, ordered by materialized path.
    DirectionTree(PrefixedUlid),
    /// Document header and sparse line identities.
    Document(DocumentId),
    /// Visible legal attributes.
    Party(PartyId, TemporalSlice),
    /// Visible information fact.
    Information(PrefixedUlid, TemporalSlice),
    /// Closing balance as of a business date.
    Balance(Resource, BusinessDate, PrefixedUlid, CurrencyCode),
    /// Published module head or a named report from that revision.
    Studio(String, Option<String>),
    /// One extension record.
    Custom(CustomRecordId),
    /// Universal journal entry, signed turnover or reconciliation metric.
    Journal(super::journal_queries::JournalQuery),
    /// Chart of Accounts or BLAKE3 dimension set query.
    Coa(CoaQuery),
    /// Settlement open items, N-ary batches, allocations view, and account turnovers.
    Settlement(crate::ports::settlement_queries::SettlementQuery),
    /// Month-close runs, preflight reports, VAT 170 proportion, and PBU 18 snapshots.
    MonthClose(super::month_close::MonthCloseQuery),
}
/// Decode supported views, preserving legacy dispatch for other keys.
pub fn query(key: &str, filters_json: &str) -> Result<Option<MetadataQuery>, ProblemDetails> {
    if let Some(q) = super::journal_queries::query(key, filters_json)? {
        return Ok(Some(MetadataQuery::Journal(q)));
    }
    if let Some(q) = super::settlement_queries::parse_query(key, filters_json)? {
        return Ok(Some(MetadataQuery::Settlement(q)));
    }
    if let Some(q) = super::month_close::parse_query(key, filters_json)? {
        return Ok(Some(MetadataQuery::MonthClose(q)));
    }
    if let Some(coa) = crate::adapters::coa::parse_query(key, filters_json)? {
        return Ok(Some(MetadataQuery::Coa(coa)));
    }
    fn parse<T: for<'de> Deserialize<'de>>(raw: &str, key: &str) -> Result<T, ProblemDetails> {
        serde_json::from_str(raw).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", format!("{key}: {e}"))
        })
    }
    Ok(Some(match key {
        "org.direction.tree" => {
            let f: DirectionTreeFilters = parse(filters_json, key)?;
            MetadataQuery::DirectionTree(f.id)
        }
        "doc.header" => {
            let f: DocumentFilters = parse(filters_json, key)?;
            MetadataQuery::Document(f.doc_id)
        }
        "party.version.as_of" => {
            let f: PartyFilters = parse(filters_json, key)?;
            MetadataQuery::Party(f.party_id, f.slice)
        }
        "info.as_of" => {
            let f: InformationFilters = parse(filters_json, key)?;
            MetadataQuery::Information(f.resource_id, f.slice)
        }
        "accum.balance_as_of" => {
            let f: BalanceFilters = parse(filters_json, key)?;
            MetadataQuery::Balance(f.resource, f.date, f.direction_id, f.currency)
        }
        "studio.schema.active" | "studio.report" => {
            let f: StudioFilters = parse(filters_json, key)?;
            if (key == "studio.report") != f.report_key.is_some() {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "expected a named report",
                ));
            }
            MetadataQuery::Studio(f.module_key, f.report_key)
        }
        "studio.record" => {
            let f: CustomFilters = parse(filters_json, key)?;
            MetadataQuery::Custom(f.id)
        }
        _ => return Ok(None),
    }))
}
