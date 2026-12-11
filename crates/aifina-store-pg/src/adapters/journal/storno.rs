//! Read all original book emissions inside the reversing transaction.
use super::{Repository, db};
use aifina_core::{JournalEntryId, ProblemDetails};
use aifina_ledger::domain::journal::sealed::SealedGroup;
impl Repository<'_> {
    pub(super) async fn read_original(
        &mut self,
        id: &JournalEntryId,
    ) -> Result<SealedGroup, ProblemDetails> {
        let raw: String = sqlx::query_scalar(include_str!(
            "../../../sql/universal_journal/queries/original_group.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(id.as_str())
        .bind(self.ctx.read_sensitive)
        .bind(&self.ctx.visible_direction_ids)
        .fetch_one(&mut *self.conn)
        .await
        .map_err(db)?;
        serde_json::from_str(&raw).map_err(db)
    }
}
