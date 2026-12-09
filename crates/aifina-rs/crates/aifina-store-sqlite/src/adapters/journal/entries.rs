//! Store a validated group as normalized headers, lines, explicit pairs and seals.
use super::{Repository, db};
use crate::adapters::coa::SqliteCoaRepository;
use aifina_core::{JournalEntryId, PrefixedUlid, ProblemDetails, canonicalize_jcs_string};
use aifina_ledger::ports::coa::CoaRepository;
use aifina_ledger::{
    domain::{coa::AccountVersion, journal::sealed::SealedGroup},
    ports::{dimensions::DimensionSetRepository, journal::JournalRepository},
};
use std::collections::{BTreeMap, btree_map::Entry};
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
        // Lines of one group usually share a few dimension sets; fetch each set once.
        let mut sets = BTreeMap::new();
        for entry in &group.posting.entries {
            for line in &entry.lines {
                if let Some(set_id) = &line.dimension_set_id {
                    let stored = match sets.entry(set_id) {
                        Entry::Occupied(hit) => hit.into_mut(),
                        Entry::Vacant(slot) => slot.insert(
                            coa.get_dimension_set(self.ctx, set_id)
                                .await?
                                .map(|s| s.entries),
                        ),
                    };
                    if stored.as_ref() != Some(&line.leg.extra_dims) {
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
            crate::adapters::periods::admission::admit_close_run_entries(
                self.conn, self.ctx, group,
            )?;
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
