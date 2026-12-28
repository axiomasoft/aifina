use super::{Repository, db, invalid};
use aifina_core::ProblemDetails;
use aifina_core::{BusinessDate, CurrencyCode, DocumentId, Money, PrefixedUlid};
use aifina_ledger::domain::posting::PostingLine;
use aifina_ledger::{
    domain::balance::Movement,
    domain::{
        balance::Resource,
        documents::{Draft, Line, revision_conflict},
    },
    ports::DocumentRepository,
};
use rusqlite::OptionalExtension;
impl DocumentRepository for Repository<'_> {
    async fn post_with_hooks(
        &mut self,
        document: &DocumentId,
        date: BusinessDate,
        currency: CurrencyCode,
        base: Option<aifina_ledger::domain::journal::PostingGroup>,
        key: &str,
    ) -> Result<(), ProblemDetails> {
        let (ctx, sandbox, now) = (self.ctx, self.sandbox, self.now);
        super::posting_hooks::post(self, ctx, sandbox, document, date, currency, base, key, now)
            .await
    }

    async fn commit_journal(
        &mut self,
        group: aifina_ledger::domain::journal::PostingGroup,
        key: &str,
    ) -> Result<(), ProblemDetails> {
        crate::adapters::journal::commit_document(self.conn, self.ctx, group, key, self.now)
            .await
            .map(|_| ())
    }

    async fn reversal_draft(
        &mut self,
        c: &aifina_ledger::domain::documents::Correction,
    ) -> Result<(), ProblemDetails> {
        self.reversal_draft(c).await
    }
    async fn mark_reversed(&mut self, id: &DocumentId) -> Result<(), ProblemDetails> {
        self.mark_reversed(id).await
    }
    async fn create(&mut self, draft: &Draft) -> Result<(), ProblemDetails> {
        if self.sandbox
            || draft.direction_id.prefix() != "dir"
            || !(self.ctx.visible_direction_ids == "*"
                || self
                    .ctx
                    .visible_direction_ids
                    .split(',')
                    .any(|v| v == draft.direction_id.as_str()))
        {
            return Err(invalid("inaccessible draft direction"));
        }
        self.conn
            .execute(
                include_str!("../../../sql/queries/metadata/create_draft.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    draft.doc_id.as_str(),
                    draft.doc_type.as_str(),
                    draft.economic_date.to_string(),
                    draft.currency.as_str(),
                    draft.direction_id.as_str(),
                    self.now
                ],
            )
            .map_err(db)?;
        Ok(())
    }
    async fn lock_draft(
        &mut self,
        id: &DocumentId,
        revision: i64,
    ) -> Result<(String, BusinessDate, CurrencyCode), ProblemDetails> {
        let (kind, date, currency) = self
            .conn
            .query_row(
                include_str!("../../../sql/queries/metadata/lock_draft.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    id.as_str(),
                    self.ctx.visible_direction_ids.as_str(),
                    revision
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(db)?
            .ok_or_else(revision_conflict)?;
        Ok((
            kind,
            BusinessDate::parse(&date).map_err(invalid)?,
            CurrencyCode::parse(&currency).map_err(invalid)?,
        ))
    }
    async fn insert_line(&mut self, id: &DocumentId, line: &Line) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                include_str!("../../../sql/queries/metadata/insert_line.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    id.as_str(),
                    line.id.as_str(),
                    line.line_no,
                    line.quantity.raw().to_string(),
                    line.amount.minor,
                    line.tax.minor,
                    aifina_core::canonicalize_jcs_string(
                        &serde_json::to_value(&line.resource).map_err(invalid)?
                    )
                    .map_err(invalid)?,
                    self.now
                ],
            )
            .map_err(db)?;
        Ok(())
    }
    async fn update_line(&mut self, id: &DocumentId, line: &Line) -> Result<(), ProblemDetails> {
        if self
            .conn
            .execute(
                include_str!("../../../sql/queries/metadata/update_line.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    id.as_str(),
                    line.id.as_str(),
                    line.line_no,
                    line.quantity.raw().to_string(),
                    line.amount.minor,
                    line.tax.minor,
                    aifina_core::canonicalize_jcs_string(
                        &serde_json::to_value(&line.resource).map_err(invalid)?
                    )
                    .map_err(invalid)?
                ],
            )
            .map_err(db)?
            != 1
        {
            return Err(revision_conflict());
        }
        Ok(())
    }
    async fn remove_line(
        &mut self,
        id: &DocumentId,
        line: &PrefixedUlid,
    ) -> Result<(), ProblemDetails> {
        if self
            .conn
            .execute(
                include_str!("../../../sql/queries/metadata/delete_line.sql"),
                rusqlite::params![self.ctx.org_id.as_str(), id.as_str(), line.as_str()],
            )
            .map_err(db)?
            != 1
        {
            return Err(revision_conflict());
        }
        Ok(())
    }
    async fn amounts(&mut self, id: &DocumentId) -> Result<Vec<(i64, i64)>, ProblemDetails> {
        self.conn
            .prepare(include_str!(
                "../../../sql/queries/metadata/line_amounts.sql"
            ))
            .map_err(db)?
            .query_map(
                rusqlite::params![self.ctx.org_id.as_str(), id.as_str()],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .map_err(db)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db)
    }
    async fn finish_patch(
        &mut self,
        id: &DocumentId,
        revision: i64,
        total: Money,
        tax: Money,
    ) -> Result<(), ProblemDetails> {
        if self
            .conn
            .execute(
                include_str!("../../../sql/queries/metadata/finish_patch.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    id.as_str(),
                    revision,
                    total.minor,
                    tax.minor
                ],
            )
            .map_err(db)?
            != 1
        {
            return Err(revision_conflict());
        }
        Ok(())
    }
    async fn check_period(&mut self, date: BusinessDate) -> Result<(), ProblemDetails> {
        let period = date.to_string();
        let row = self
            .conn
            .query_row(
                include_str!("../../../sql/queries/metadata/period_gate.sql"),
                rusqlite::params![self.ctx.org_id.as_str(), &period[..7]],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()
            .map_err(db)?;
        if !row.is_some_and(|(status, epoch)| status == "OPEN" && epoch > 0) {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.period_locked",
                "Register period is closed or unconfigured",
            )
            .with_status(409));
        }
        Ok(())
    }
    async fn posting_lines(&mut self, id: &DocumentId) -> Result<Vec<PostingLine>, ProblemDetails> {
        self.load_posting_lines(id).await
    }
    async fn adjust(
        &mut self,
        key: &Resource,
        delta: i64,
        idempotency: &str,
    ) -> Result<(), ProblemDetails> {
        self.adjust_slots(key, delta, idempotency).await
    }
    async fn next_number(
        &mut self,
        doc_type: &str,
        year: i16,
        node: &str,
    ) -> Result<String, ProblemDetails> {
        self.allocate(doc_type, year, node).await
    }
    async fn record(
        &mut self,
        id: &DocumentId,
        date: BusinessDate,
        movement: &Movement,
    ) -> Result<(), ProblemDetails> {
        self.append_movement(id, date, movement).await
    }
    async fn seal(
        &mut self,
        id: &DocumentId,
        number: &str,
        revision: i64,
    ) -> Result<(), ProblemDetails> {
        if self
            .conn
            .execute(
                include_str!("../../../sql/queries/metadata/seal_draft.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    id.as_str(),
                    number,
                    self.now,
                    self.ctx.actor_id.as_str(),
                    revision
                ],
            )
            .map_err(db)?
            != 1
        {
            return Err(revision_conflict());
        }
        Ok(())
    }
}
