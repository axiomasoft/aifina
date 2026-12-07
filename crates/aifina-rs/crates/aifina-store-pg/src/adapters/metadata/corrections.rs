use super::{Repository, db, invalid};
use aifina_core::ProblemDetails;
use aifina_core::{DocumentId, PrefixedUlid, QtyScaled11};
use aifina_ledger::domain::documents::Correction;
impl Repository<'_> {
    pub(super) async fn reversal_draft(&mut self, c: &Correction) -> Result<(), ProblemDetails> {
        let row = sqlx::query_as::<_, (String,)>(include_str!(
            "../../../sql/queries/metadata/lock_original.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(c.original.as_str())
        .bind(self.ctx.visible_direction_ids.as_str())
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db)?;
        if row.as_ref().map(|r| r.0.as_str()) != Some("POSTED") {
            return Err(invalid("original is not posted or accessible"));
        }
        sqlx::query(include_str!(
            "../../../sql/queries/metadata/create_reversal.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(c.original.as_str())
        .bind(c.doc_id.as_str())
        .bind(c.date.to_string())
        .bind(self.now)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        let lines = sqlx::query_as::<_, (i64, String, i64, i64, i64, String)>(include_str!(
            "../../../sql/queries/metadata/original_lines.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(c.original.as_str())
        .fetch_all(&mut *self.conn)
        .await
        .map_err(db)?;
        for (line_no, qty, amount, tax, price, ext) in lines {
            let qty = QtyScaled11(
                qty.parse::<i128>()
                    .map_err(invalid)?
                    .checked_neg()
                    .ok_or_else(|| invalid("quantity overflow"))?,
            );
            let line = PrefixedUlid::generate("lin").map_err(invalid)?;
            sqlx::query(include_str!(
                "../../../sql/queries/metadata/reverse_line.sql"
            ))
            .bind(self.ctx.org_id.as_str())
            .bind(c.doc_id.as_str())
            .bind(line.as_str())
            .bind(line_no)
            .bind(qty.raw().to_string())
            .bind(
                amount
                    .checked_neg()
                    .ok_or_else(|| invalid("amount overflow"))?,
            )
            .bind(tax.checked_neg().ok_or_else(|| invalid("tax overflow"))?)
            .bind(ext)
            .bind(price)
            .bind(self.now)
            .execute(&mut *self.conn)
            .await
            .map_err(db)?
            .rows_affected();
        }
        Ok(())
    }
    pub(super) async fn mark_reversed(&mut self, id: &DocumentId) -> Result<(), ProblemDetails> {
        if sqlx::query(include_str!(
            "../../../sql/queries/metadata/reverse_original.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(id.as_str())
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected()
            != 1
        {
            return Err(invalid("original already reversed"));
        }
        Ok(())
    }
}
