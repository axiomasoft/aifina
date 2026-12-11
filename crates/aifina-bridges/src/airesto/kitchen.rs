//! Natural quantities from the source document, before stock valuation.
use super::{decode, envelope, invalid};
use aifina_core::{CustomRecordId, ProblemDetails, QtyMicro};
use serde::Deserialize;

/// Ingredients or purchased goods issued by one warehouse.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Consumption {
    /// Issuing warehouse.
    pub warehouse_id: CustomRecordId,
    /// Immutable original held in custody.
    pub original_doc_ref: String,
    /// Positive natural quantities.
    pub lines: Vec<Line>,
}
/// One inventory item issued.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Line {
    /// Catalog item identity.
    pub item_id: CustomRecordId,
    /// Millionths of a unit.
    pub qty_micro: QtyMicro,
}
/// Parse the warehouse issue independently of any valuation supplied by the sender.
pub fn parse(raw: &[u8]) -> Result<Consumption, ProblemDetails> {
    let v = envelope(raw, "resto.kitchen_consumption.v1")?;
    let doc: Consumption = decode(&v)?;
    if doc.original_doc_ref.trim().is_empty()
        || doc.lines.is_empty()
        || doc.lines.iter().any(|l| l.qty_micro.raw() <= 0)
    {
        return Err(invalid("missing original or positive item quantities"));
    }
    Ok(doc)
}
