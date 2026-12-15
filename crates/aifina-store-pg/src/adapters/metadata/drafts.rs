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
        sqlx::query(include_str!(
            "../../../sql/queries/metadata/create_draft.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(draft.doc_id.as_str())
        .bind(draft.doc_type.as_str())
        .bind(draft.economic_date.to_string())
        .bind(draft.currency.as_str())
        .bind(draft.direction_id.as_str())
        .bind(self.now)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        Ok(())
    }
    async fn lock_draft(
        &mut self,
        id: &DocumentId,
        revision: i64,
    ) -> Result<(String, BusinessDate, CurrencyCode), ProblemDetails> {
        let (kind, date, currency) = sqlx::query_as::<_, (String, String, String)>(include_str!(
            "../../../sql/queries/metadata/lock_draft.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(id.as_str())
        .bind(self.ctx.visible_direction_ids.as_str())
        .bind(revision)
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db)?
        .ok_or_else(revision_conflict)?;
        Ok((
            kind,
            BusinessDate::parse(&date).map_err(invalid)?,
            CurrencyCode::parse(&currency).map_err(invalid)?,
        ))
    }
    async fn insert_line(&mut self, id: &DocumentId, line: &Line) -> Result<(), ProblemDetails> {
        sqlx::query(include_str!(
            "../../../sql/queries/metadata/insert_line.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(id.as_str())
        .bind(line.id.as_str())
        .bind(line.line_no)
        .bind(line.quantity.raw().to_string())
        .bind(line.amount.minor)
        .bind(line.tax.minor)
        .bind(
            aifina_core::canonicalize_jcs_string(
                &serde_json::to_value(&line.resource).map_err(invalid)?,
            )
            .map_err(invalid)?,
        )
        .bind(self.now)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        Ok(())
    }
    async fn update_line(&mut self, id: &DocumentId, line: &Line) -> Result<(), ProblemDetails> {
        if sqlx::query(include_str!(
            "../../../sql/queries/metadata/update_line.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(id.as_str())
        .bind(line.id.as_str())
        .bind(line.line_no)
        .bind(line.quantity.raw().to_string())
        .bind(line.amount.minor)
        .bind(line.tax.minor)
        .bind(
            aifina_core::canonicalize_jcs_string(
                &serde_json::to_value(&line.resource).map_err(invalid)?,
            )
            .map_err(invalid)?,
        )
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected()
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
        if sqlx::query(include_str!(
            "../../../sql/queries/metadata/delete_line.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(id.as_str())
        .bind(line.as_str())
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected()
            != 1
        {
            return Err(revision_conflict());
        }
        Ok(())
    }
    async fn amounts(&mut self, id: &DocumentId) -> Result<Vec<(i64, i64)>, ProblemDetails> {
        sqlx::query_as::<_, (i64, i64)>(include_str!(
            "../../../sql/queries/metadata/line_amounts.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(id.as_str())
        .fetch_all(&mut *self.conn)
        .await
        .map_err(db)
    }
    async fn finish_patch(
        &mut self,
        id: &DocumentId,
        revision: i64,
        total: Money,
        tax: Money,
    ) -> Result<(), ProblemDetails> {
        if sqlx::query(include_str!(
            "../../../sql/queries/metadata/finish_patch.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(id.as_str())
        .bind(revision)
        .bind(total.minor)
        .bind(tax.minor)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected()
            != 1
        {
            return Err(revision_conflict());
        }
        Ok(())
    }
    async fn check_period(&mut self, date: BusinessDate) -> Result<(), ProblemDetails> {
        let period = date.to_string();
        let row = sqlx::query_as::<_, (String, i64)>(include_str!(
            "../../../sql/queries/metadata/period_gate.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(&period[..7])
        .fetch_optional(&mut *self.conn)
        .await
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
        if sqlx::query(include_str!("../../../sql/queries/metadata/seal_draft.sql"))
            .bind(self.ctx.org_id.as_str())
            .bind(id.as_str())
            .bind(number)
            .bind(self.now)
            .bind(self.ctx.actor_id.as_str())
            .bind(revision)
            .execute(&mut *self.conn)
            .await
            .map_err(db)?
            .rows_affected()
            != 1
        {
            return Err(revision_conflict());
        }
        Ok(())
    }
}
