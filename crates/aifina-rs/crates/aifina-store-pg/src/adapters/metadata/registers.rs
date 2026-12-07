use super::{Repository, db, invalid};
use aifina_core::ProblemDetails;
use aifina_core::{BusinessDate, DocumentId, PrefixedUlid, QtyScaled11};
use aifina_ledger::domain::posting::PostingLine;
use aifina_ledger::{
    domain::balance::Movement,
    domain::{balance::Resource, documents::print_number},
};
impl Repository<'_> {
    pub(super) async fn load_posting_lines(
        &mut self,
        id: &DocumentId,
    ) -> Result<Vec<PostingLine>, ProblemDetails> {
        let lines = sqlx::query_as::<_, (String, String, i64)>(include_str!(
            "../../../sql/queries/metadata/movement_lines.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(id.as_str())
        .fetch_all(&mut *self.conn)
        .await
        .map_err(db)?;
        lines
            .into_iter()
            .map(|(ext, qty, amount)| {
                let resource: Resource = serde_json::from_str(&ext).map_err(invalid)?;
                Ok(PostingLine {
                    resource,
                    quantity: QtyScaled11(qty.parse().map_err(invalid)?),
                    amount,
                })
            })
            .collect()
    }
    pub(super) async fn allocate(
        &mut self,
        kind: &str,
        year: i16,
        node: &str,
    ) -> Result<String, ProblemDetails> {
        let (number, width, prefix) = sqlx::query_as::<_, (i64, i64, String)>(include_str!(
            "../../../sql/queries/metadata/allocate_number.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(kind)
        .bind(i64::from(year))
        .bind(node)
        .fetch_one(&mut *self.conn)
        .await
        .map_err(db)?;

        print_number(
            &prefix,
            year,
            node,
            u8::try_from(width).map_err(invalid)?,
            number,
        )
    }

    pub(super) async fn append_movement(
        &mut self,
        id: &DocumentId,
        date: BusinessDate,
        m: &Movement,
    ) -> Result<(), ProblemDetails> {
        let (seq,) = sqlx::query_as::<_, (i64,)>(include_str!(
            "../../../sql/queries/metadata/movement_sequence.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .fetch_one(&mut *self.conn)
        .await
        .map_err(db)?;
        let movement = PrefixedUlid::generate("mov").map_err(invalid)?;
        sqlx::query(include_str!(
            "../../../sql/queries/metadata/append_movement.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(movement.as_str())
        .bind(seq)
        .bind(date.to_string())
        .bind(id.as_str())
        .bind(m.resource.scope_kind.key())
        .bind(m.resource.warehouse_id.as_str())
        .bind(m.resource.item_variant_id.as_str())
        .bind(m.delta.raw().signum())
        .bind(m.delta.raw().abs())
        .bind(m.amount)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        Ok(())
    }
}
