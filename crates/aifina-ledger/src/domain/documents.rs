//! Draft identity, amount validation and late numbering.
use super::balance::{Resource, invalid};
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, Money, PrefixedUlid, ProblemDetails, QtyScaled11,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
/// New register movement document.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Draft {
    /// Stable document ID.
    pub doc_id: DocumentId,
    /// Determines required contributors.
    pub doc_type: String,
    /// Effective posting date.
    pub economic_date: BusinessDate,
    /// Common document currency.
    pub currency: CurrencyCode,
    /// Visibility dimension.
    pub direction_id: PrefixedUlid,
}
/// Complete replacement values for one changed line.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Line {
    /// Persistent line identity.
    pub id: PrefixedUlid,
    /// Display order.
    pub line_no: i64,
    /// Signed primary quantity.
    pub quantity: QtyScaled11,
    /// Signed amount.
    pub amount: Money,
    /// Signed tax.
    pub tax: Money,
    /// Physical resource moved when posted.
    pub resource: Resource,
}
/// Sparse draft edit under one revision CAS.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchDocumentLinesDiffCommand {
    /// Draft identity.
    pub doc_id: DocumentId,
    /// Revision observed by editor.
    pub expected_draft_revision: i64,
    /// New identities.
    pub added_lines: Vec<Line>,
    /// Existing rows to replace.
    pub updated_lines: Vec<Line>,
    /// Existing rows to remove.
    pub removed_line_ids: Vec<PrefixedUlid>,
}
impl PatchDocumentLinesDiffCommand {
    /// Check duplicate IDs, batch limit, and the header currency before editing rows.
    pub fn validate(&self, currency: CurrencyCode, limit: usize) -> Result<(), ProblemDetails> {
        let mut seen = BTreeSet::new();
        for line in self.added_lines.iter().chain(&self.updated_lines) {
            if !(1..=9000).contains(&line.line_no)
                || line.amount.currency != currency
                || line.tax.currency != currency
            {
                return Err(invalid("line number or currency mismatch"));
            }
            if !seen.insert(&line.id) {
                return Err(invalid("duplicate line identity"));
            }
        }
        for id in &self.removed_line_ids {
            if !seen.insert(id) {
                return Err(invalid("duplicate line identity"));
            }
        }
        if seen.len() > limit {
            return Err(invalid("draft patch exceeds configured limit"));
        }
        Ok(())
    }
}
/// Posting precondition.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Post {
    /// Journal allocation of a register-and-journal document.
    pub journal: Option<super::journal::PostingGroup>,
    /// Draft identity.
    pub doc_id: DocumentId,
    /// Expected revision.
    pub expected_draft_revision: i64,
}
/// Format only a successfully allocated counter in its own series.
pub fn print_number(
    prefix: &str,
    year: i16,
    node: &str,
    width: u8,
    number: i64,
) -> Result<String, ProblemDetails> {
    if !(1..=12).contains(&width)
        || number < 1
        || number >= 10_i64.pow(u32::from(width))
        || prefix.is_empty()
        || node.is_empty()
    {
        return Err(invalid("invalid number or series capacity exhausted"));
    }
    let width = usize::from(width);
    if node == "MAIN" {
        Ok(format!("{prefix}-{year:04}-{number:0width$}"))
    } else {
        Ok(format!("{prefix}-{year:04}-{node}-{number:0width$}"))
    }
}
/// Stable revision conflict on either store.
pub fn revision_conflict() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.ledger.draft_revision_conflict",
        "Draft revision changed or document unavailable",
    )
    .with_status(409)
    .with_hint("Read the current draft and reapply your changes.")
}

/// Correct a register posting by issuing a linked reversal on an open date.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Correction {
    /// Posted source.
    pub original: DocumentId,
    /// New reversal document.
    pub doc_id: DocumentId,
    /// Effective reversal date.
    pub date: BusinessDate,
}
