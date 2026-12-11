//! Multibook journal emissions, allocation and reversal rules.
pub mod compound_and_maturity;
pub mod journal_builder;
pub mod recon_bridge_code;
pub mod storno;
use aifina_core::ProblemDetails;
pub use compound_and_maturity::{
    EntryStructureKind, MaturityAllocation, MaturityBucket, MaturitySplit, StructuredJournalEntry,
};
pub use journal_builder::{JournalBuilder, JournalEntry, JournalLine, JournalPair, PostingGroup};
pub use recon_bridge_code::ReconBridgeCode;
pub(crate) fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.ledger.invalid_journal", detail.to_string()).with_status(422)
}
pub mod sealed;
