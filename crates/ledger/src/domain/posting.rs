//! Deterministic register emission from locked primary-document lines.
use super::balance::{Movement, Resource, ScopeKind, exact_micro, invalid};
use aifina_core::{ProblemDetails, QtyMicro, QtyScaled11};

/// Primary-document inputs read in the receipt transaction.
pub struct PostingLine {
    /// Stock, cash or quota dimensions.
    pub resource: Resource,
    /// Original primary-document quantity.
    pub quantity: QtyScaled11,
    /// Signed amount in the header currency.
    pub amount: i64,
}
/// Complete proposed effects before a document number is allocated.
pub struct PostingEmissions {
    /// Changes to the operational registers.
    pub movements: Vec<Movement>,
    /// General ledger emissions across all expected books.
    pub journal: Option<super::journal::PostingGroup>,
}
/// A posting contributor calculates its emissions without storage or network access.
pub trait DocumentPostingContributor: Sync {
    /// Document type for which all required emissions are implemented.
    fn document_type(&self) -> &'static str;
    /// Build the required emissions for the locked primary document.
    fn prepare_emissions(
        &self,
        lines: Vec<PostingLine>,
        journal: Option<super::journal::PostingGroup>,
    ) -> Result<PostingEmissions, ProblemDetails> {
        if journal.is_some() {
            return Err(invalid("unexpected document journal emission"));
        }
        Ok(PostingEmissions {
            movements: self.prepare(lines)?,
            journal: None,
        })
    }
    /// Build and validate the posting buffer before the guard acquires any lock.
    fn prepare(&self, lines: Vec<PostingLine>) -> Result<Vec<Movement>, ProblemDetails>;
}
/// Register-only posting does not generate journal or tax entries.
pub struct RegisterMovementContributor;
impl DocumentPostingContributor for RegisterMovementContributor {
    fn document_type(&self) -> &'static str {
        "REGISTER_MOVEMENT"
    }
    fn prepare(&self, lines: Vec<PostingLine>) -> Result<Vec<Movement>, ProblemDetails> {
        if lines.is_empty() {
            return Err(invalid("register movement requires lines"));
        }
        lines
            .into_iter()
            .map(|line| {
                let delta = match line.resource.scope_kind {
                    ScopeKind::CashDesk50 => QtyMicro(line.amount),
                    ScopeKind::StockSku | ScopeKind::QuotaLimit => exact_micro(line.quantity)?,
                };
                if delta.raw() == 0 || delta.raw() == i64::MIN {
                    return Err(invalid("unrepresentable movement magnitude"));
                }
                Ok(Movement {
                    resource: line.resource,
                    delta,
                    amount: line.amount,
                })
            })
            .collect()
    }
}

/// Combined register and journal document with an explicit balanced allocation.
pub struct JournalDocumentContributor;
impl DocumentPostingContributor for JournalDocumentContributor {
    fn document_type(&self) -> &'static str {
        "REGISTER_AND_JOURNAL"
    }
    fn prepare_emissions(
        &self,
        lines: Vec<PostingLine>,
        journal: Option<super::journal::PostingGroup>,
    ) -> Result<PostingEmissions, ProblemDetails> {
        use super::coa::BookScope;
        let group = journal.ok_or_else(|| invalid("missing document journal emission"))?;
        if group.recon_bridge_code.books() != [BookScope::Rsbu, BookScope::Mgmt] {
            return Err(invalid(
                "document requires statutory and management emissions",
            ));
        }
        Ok(PostingEmissions {
            movements: self.prepare(lines)?,
            journal: Some(group),
        })
    }
    fn prepare(&self, lines: Vec<PostingLine>) -> Result<Vec<Movement>, ProblemDetails> {
        RegisterMovementContributor.prepare(lines)
    }
}
