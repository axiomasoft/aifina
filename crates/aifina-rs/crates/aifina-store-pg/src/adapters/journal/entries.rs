//! Store a validated group as normalized headers, lines, explicit pairs and seals.
use super::{Repository, db};
use crate::adapters::coa::PgCoaRepository;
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
        PgCoaRepository::new(self.conn)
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
        let mut coa = PgCoaRepository::new(&mut *self.conn);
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
        let seq: i64 = sqlx::query_scalar(include_str!(
            "../../../sql/universal_journal/queries/next_sequence.sql"
        ))
        .bind(org)
        .fetch_one(&mut *self.conn)
        .await
        .map_err(db)?;
        let payload = canonicalize_jcs_string(group).map_err(db)?;
        let rows = sqlx::query(include_str!(
            "../../../sql/universal_journal/queries/insert_group.sql"
        ))
        .bind(org)
        .bind(&self.ctx.visible_direction_ids)
        .bind(&payload)
        .bind(self.now)
        .bind(seq)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        if rows != 1 {
            return Err(db("posting group is outside actor scope"));
        }
        if self.soft_override {
            crate::adapters::periods::admission::admit(self.conn, self.ctx, group).await?;
        } else {
            for (entry, ident) in group.posting.entries.iter().zip(&group.identities) {
                if let Some(ref run_id) = ident.close_run_id {
                    let occurred = entry.occurred_on.unwrap_or(group.posting.occurred_on);
                    let d = occurred.inner();
                    let period = format!("{:04}-{:02}", d.year(), d.month());
                    sqlx::query("SELECT axioma.admit_close_run_entry($1, $2, $3, $4)")
                        .bind(run_id.as_str())
                        .bind(entry.book_code.as_str())
                        .bind(&period)
                        .bind(ident.id.as_str())
                        .execute(&mut *self.conn)
                        .await
                        .map_err(db)?;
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
        sqlx::query(include_str!(
            "../../../sql/universal_journal/queries/insert_entries.sql"
        ))
        .bind(org)
        .bind(id)
        .bind(self.ctx.actor_id.as_str())
        .bind(&self.request_hash)
        .bind(self.key)
        .bind(group.reason.as_deref().unwrap_or(""))
        .bind(&emissions)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        sqlx::query(include_str!(
            "../../../sql/universal_journal/queries/insert_lines.sql"
        ))
        .bind(org)
        .bind(id)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        sqlx::query(include_str!(
            "../../../sql/universal_journal/queries/insert_pairs.sql"
        ))
        .bind(org)
        .bind(id)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        sqlx::query(include_str!(
            "../../../sql/universal_journal/queries/seal_entries.sql"
        ))
        .bind(org)
        .bind(id)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        sqlx::raw_sql("SET CONSTRAINTS journal_seal_group IMMEDIATE; SET CONSTRAINTS journal_seal_group DEFERRED")
            .execute(&mut *self.conn).await.map_err(db)?;
        Ok(())
    }
}
