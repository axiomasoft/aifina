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
        let lines = self
            .conn
            .prepare_cached(include_str!(
                "../../../sql/queries/metadata/movement_lines.sql"
            ))
            .map_err(db)?
            .query_map(
                rusqlite::params![self.ctx.org_id.as_str(), id.as_str()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .map_err(db)?
            .collect::<Result<Vec<_>, _>>()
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
        let series = serde_json::to_string(&(self.ctx.org_id.as_str(), kind, year, node))
            .map_err(invalid)?;
        let (number, width, prefix) = self
            .conn
            .query_row(
                include_str!("../../../sql/queries/metadata/allocate_number.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    kind,
                    i64::from(year),
                    node,
                    &series
                ],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .map_err(db)?;
        if self
            .conn
            .execute(
                include_str!("../../../sql/queries/metadata/advance_anchor_series.sql"),
                rusqlite::params![series, number],
            )
            .map_err(db)?
            != 1
        {
            return Err(invalid("authority series watermark is ahead"));
        }
        print_number(
            &prefix,
            year,
            node,
            u8::try_from(width).map_err(invalid)?,
            number,
        )
    }
    pub(in crate::adapters) fn writer_node(&self) -> Result<String, ProblemDetails> {
        let (lineage,) = self
            .conn
            .query_row(
                include_str!("../../../sql/queries/metadata/writer_node.sql"),
                rusqlite::params![],
                |r| Ok((r.get::<_, String>(0)?,)),
            )
            .map_err(db)?;
        Ok(lineage.replace('-', "_"))
    }
    pub(super) async fn append_movement(
        &mut self,
        id: &DocumentId,
        date: BusinessDate,
        m: &Movement,
    ) -> Result<(), ProblemDetails> {
        let (seq,) = self
            .conn
            .query_row(
                include_str!("../../../sql/queries/metadata/movement_sequence.sql"),
                rusqlite::params![self.ctx.org_id.as_str()],
                |r| Ok((r.get::<_, i64>(0)?,)),
            )
            .map_err(db)?;
        let movement = PrefixedUlid::generate("mov").map_err(invalid)?;
        self.conn
            .execute(
                include_str!("../../../sql/queries/metadata/append_movement.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    movement.as_str(),
                    seq,
                    date.to_string(),
                    id.as_str(),
                    m.resource.scope_kind.key(),
                    m.resource.warehouse_id.as_str(),
                    m.resource.item_variant_id.as_str(),
                    m.delta.raw().signum(),
                    m.delta.raw().abs(),
                    m.amount
                ],
            )
            .map_err(db)?;
        Ok(())
    }
}
