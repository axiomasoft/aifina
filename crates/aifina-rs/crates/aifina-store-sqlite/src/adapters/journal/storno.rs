//! Read all original book emissions inside the reversing transaction.
use super::{Repository, db};
use aifina_core::{JournalEntryId, ProblemDetails};
use aifina_ledger::domain::journal::sealed::SealedGroup;
impl Repository<'_> {
    pub(super) async fn read_original(
        &mut self,
        id: &JournalEntryId,
    ) -> Result<SealedGroup, ProblemDetails> {
        let raw: String = self
            .conn
            .query_row(
                include_str!("../../../sql/universal_journal/queries/original_group.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    id.as_str(),
                    self.ctx.read_sensitive,
                    &self.ctx.visible_direction_ids
                ],
                |r| r.get(0),
            )
            .map_err(db)?;
        serde_json::from_str(&raw).map_err(db)
    }
}
