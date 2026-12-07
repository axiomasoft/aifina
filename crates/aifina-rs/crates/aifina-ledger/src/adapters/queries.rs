//! Typed selectors shared by native and server read routes.
use crate::domain::balance::Resource;
use aifina_core::{
    BusinessDate, CurrencyCode, CustomRecordId, DocumentId, PartyId, PrefixedUlid, ProblemDetails,
    domain::temporal::TemporalSlice,
};
use serde::Deserialize;
use serde_json::Value;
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
    /// One extension record.
    Custom(CustomRecordId),
}
/// Decode supported views, preserving legacy dispatch for other keys.
pub fn query(key: &str, filters: &Value) -> Result<Option<MetadataQuery>, ProblemDetails> {
    fn field<T: for<'de> Deserialize<'de>>(v: &Value, key: &str) -> Result<T, ProblemDetails> {
        serde_json::from_value(v[key].clone()).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", format!("{key}: {e}"))
        })
    }
    Ok(Some(match key {
        "org.direction.tree" => MetadataQuery::DirectionTree(field(filters, "id")?),
        "doc.header" => MetadataQuery::Document(field(filters, "docId")?),
        "party.version.as_of" => {
            MetadataQuery::Party(field(filters, "partyId")?, field(filters, "slice")?)
        }
        "info.as_of" => {
            MetadataQuery::Information(field(filters, "resourceId")?, field(filters, "slice")?)
        }
        "accum.balance_as_of" => MetadataQuery::Balance(
            field(filters, "resource")?,
            field(filters, "date")?,
            field(filters, "directionId")?,
            field(filters, "currency")?,
        ),
        "studio.record" => MetadataQuery::Custom(field(filters, "id")?),
        _ => return Ok(None),
    }))
}
