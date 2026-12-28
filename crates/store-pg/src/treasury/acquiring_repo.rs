//! Acquiring postings participate in the bank command's active receipt transaction.
use crate::adapters::{coa::PgCoaRepository, journal::Repository, tax::transaction::Transaction};
use kernel::{BusinessDate, JournalEntryId, ProblemDetails, TenantCtx, jcs_sha256_hex};
use ledger::application::posting_pipeline::PostingPipeline;
use store_sqlite::engines::bank::acquiring::{AcquiringJournal, JournalMapping, group};
use tax::adapters::storage::failure;
use treasury::acquiring::posting_service::Posting;
impl AcquiringJournal for Transaction<'_> {
    async fn post(
        &mut self,
        ctx: &TenantCtx,
        date: BusinessDate,
        mapping: &JournalMapping,
        legs: &[Posting],
        key: &str,
        now: i64,
    ) -> Result<JournalEntryId, ProblemDetails> {
        let group = group(
            &mut PgCoaRepository::new(self.0),
            ctx,
            date,
            legs,
            mapping,
            now,
        )
        .await?;
        let mut repo = Repository {
            conn: self.0,
            ctx,
            now,
            soft_override: false,
            request_hash: jcs_sha256_hex(&group).map_err(failure)?,
            key,
        };
        let sealed = PostingPipeline::commit_posting_group(&mut repo, group, now).await?;
        sealed
            .identities
            .into_iter()
            .next()
            .map(|i| i.id)
            .ok_or_else(|| failure("missing statutory header"))
    }
}
