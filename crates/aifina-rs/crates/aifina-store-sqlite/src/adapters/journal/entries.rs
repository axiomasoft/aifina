//! Store a validated group as normalized headers, lines, explicit pairs and seals.
use super::{Repository, db};
use crate::adapters::coa::SqliteCoaRepository;
use aifina_core::{JournalEntryId, PrefixedUlid, ProblemDetails, canonicalize_jcs_string};
use aifina_ledger::ports::coa::CoaRepository;
use aifina_ledger::{
    domain::{coa::AccountVersion, journal::sealed::SealedGroup},
    ports::{dimensions::DimensionSetRepository, journal::JournalRepository},
};
impl JournalRepository for Repository<'_> {
    async fn account_version(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<AccountVersion, ProblemDetails> {
        SqliteCoaRepository::new(self.conn)
            .resolve_version_by_id(self.ctx, id)
            .await?
            .ok_or_else(|| db("unknown account version"))
    }
    async fn original_group(&mut self, id: &JournalEntryId) -> Result<SealedGroup, ProblemDetails> {
        self.read_original(id).await
    }
    async fn seal_group(&mut self, group: &SealedGroup) -> Result<(), ProblemDetails> {
        let org = self.ctx.org_id.as_str();
        let id = group.id.as_str();
        let mut coa = SqliteCoaRepository::new(self.conn);
        for entry in &group.posting.entries {
            for line in &entry.lines {
                if let Some(set_id) = &line.dimension_set_id {
                    if !coa
                        .get_dimension_set(self.ctx, set_id)
                        .await?
                        .is_some_and(|s| s.entries == line.leg.extra_dims)
                    {
                        return Err(db("dimension set does not match line"));
                    }
                } else if !line.leg.extra_dims.is_empty() {
                    return Err(db("missing dimension set"));
                }
            }
        }
        let seq: i64 = self
            .conn
            .query_row(
                include_str!("../../../sql/universal_journal/queries/next_sequence.sql"),
                rusqlite::params![org],
                |r| r.get(0),
            )
            .map_err(db)?;
        let payload = canonicalize_jcs_string(group).map_err(db)?;
        let rows = self
            .conn
            .execute(
                include_str!("../../../sql/universal_journal/queries/insert_group.sql"),
                rusqlite::params![
                    org,
                    &self.ctx.visible_direction_ids,
                    &payload,
                    self.now,
                    seq,
                    self.ctx.read_sensitive
                ],
            )
            .map_err(db)?;
        if rows != 1 {
            return Err(db("posting group is outside actor scope"));
        }
        if self.soft_override {
            crate::adapters::periods::admission::admit(self.conn, self.ctx, group)?;
        } else {
            for (entry, ident) in group.posting.entries.iter().zip(&group.identities) {
                if let Some(ref run_id) = ident.close_run_id {
                    let occurred = entry.occurred_on.unwrap_or(group.posting.occurred_on);
                    let d = occurred.inner();
                    let period = format!("{:04}-{:02}", d.year(), d.month());
                    crate::adapters::periods::admission::admit_close_run_entry(
                        self.conn,
                        self.ctx,
                        run_id.as_str(),
                        entry.book_code.as_str(),
                        &period,
                        ident.id.as_str(),
                    )?;
                }
            }
        }
        let emitted_books: Vec<&str> = group
            .posting
            .entries
            .iter()
            .map(|e| e.book_code.as_str())
            .collect();
        let emissions = canonicalize_jcs_string(&emitted_books).map_err(db)?;
        self.conn
            .execute(
                include_str!("../../../sql/universal_journal/queries/insert_entries.sql"),
                rusqlite::params![
                    org,
                    id,
                    self.ctx.actor_id.as_str(),
                    &self.request_hash,
                    self.key,
                    group.reason.as_deref().unwrap_or(""),
                    &emissions
                ],
            )
            .map_err(db)?;
        self.conn
            .execute(
                include_str!("../../../sql/universal_journal/queries/insert_lines.sql"),
                rusqlite::params![org, id],
            )
            .map_err(db)?;
        self.conn
            .execute(
                include_str!("../../../sql/universal_journal/queries/insert_pairs.sql"),
                rusqlite::params![org, id],
            )
            .map_err(db)?;
        self.conn
            .execute(
                include_str!("../../../sql/universal_journal/queries/seal_entries.sql"),
                rusqlite::params![org, id],
            )
            .map_err(db)?;
        Ok(())
    }
}
