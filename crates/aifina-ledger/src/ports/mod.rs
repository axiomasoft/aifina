//! Transaction-bound metadata repository. Its owner commits the receipt and effects.
pub mod coa;
pub mod dimensions;
pub mod fx;
use crate::domain::balance::Movement;
use crate::domain::posting::PostingLine;
use crate::domain::{
    balance::Resource,
    documents::{Draft, Line},
};
use aifina_core::{BusinessDate, CurrencyCode, DocumentId, Money, PrefixedUlid, ProblemDetails};

/// Storage operations within one authorized write transaction.
#[allow(async_fn_in_trait)]
pub trait DocumentRepository {
    /// Execute installed posting extensions and commit the combined journal in the receipt TX.
    async fn post_with_hooks(
        &mut self,
        document: &DocumentId,
        date: BusinessDate,
        currency: CurrencyCode,
        base: Option<crate::domain::journal::PostingGroup>,
        key: &str,
    ) -> Result<(), ProblemDetails>;

    /// Persist the prepared journal in the same transaction as the subledger effects.
    async fn commit_journal(
        &mut self,
        group: crate::domain::journal::PostingGroup,
        key: &str,
    ) -> Result<(), ProblemDetails>;

    /// Lock the original and copy negated amounts into a linked draft.
    async fn reversal_draft(
        &mut self,
        c: &crate::domain::documents::Correction,
    ) -> Result<(), ProblemDetails>;
    /// Mark the original reversed while preserving every printed field.
    async fn mark_reversed(&mut self, id: &DocumentId) -> Result<(), ProblemDetails>;
    /// Insert a new unnumbered draft.
    async fn create(&mut self, draft: &Draft) -> Result<(), ProblemDetails>;
    /// Lock the draft under its observed revision and return type, date and currency.
    async fn lock_draft(
        &mut self,
        id: &DocumentId,
        revision: i64,
    ) -> Result<(String, BusinessDate, CurrencyCode), ProblemDetails>;
    /// Insert one draft line.
    async fn insert_line(&mut self, id: &DocumentId, line: &Line) -> Result<(), ProblemDetails>;
    /// Update exactly one line owned by this draft.
    async fn update_line(&mut self, id: &DocumentId, line: &Line) -> Result<(), ProblemDetails>;
    /// Delete exactly one line owned by this draft.
    async fn remove_line(
        &mut self,
        id: &DocumentId,
        line: &PrefixedUlid,
    ) -> Result<(), ProblemDetails>;
    /// Load signed minor units from the resulting rows.
    async fn amounts(&mut self, id: &DocumentId) -> Result<Vec<(i64, i64)>, ProblemDetails>;
    /// Advance the draft revision and store its recalculated totals.
    async fn finish_patch(
        &mut self,
        id: &DocumentId,
        revision: i64,
        total: Money,
        tax: Money,
    ) -> Result<(), ProblemDetails>;
    /// Verify the persistent period lock under a shared lock.
    async fn check_period(&mut self, date: BusinessDate) -> Result<(), ProblemDetails>;
    /// Read and validate register movement inputs.
    async fn posting_lines(&mut self, id: &DocumentId) -> Result<Vec<PostingLine>, ProblemDetails>;
    /// Apply a consolidated balance under the storage engine's lock protocol.
    async fn adjust(
        &mut self,
        key: &Resource,
        delta: i64,
        idempotency_key: &str,
    ) -> Result<(), ProblemDetails>;
    /// Allocate immediately before recording the posting.
    async fn next_number(
        &mut self,
        doc_type: &str,
        year: i16,
        node: &str,
    ) -> Result<String, ProblemDetails>;
    /// Append an immutable register movement.
    async fn record(
        &mut self,
        id: &DocumentId,
        date: BusinessDate,
        movement: &Movement,
    ) -> Result<(), ProblemDetails>;
    /// Persist number, posting attribution and final state.
    async fn seal(
        &mut self,
        id: &DocumentId,
        number: &str,
        revision: i64,
    ) -> Result<(), ProblemDetails>;
}
pub mod journal;
pub mod month_close;
pub mod pagination;
pub mod periods;
pub mod settlement;
pub mod settlement_queries;
