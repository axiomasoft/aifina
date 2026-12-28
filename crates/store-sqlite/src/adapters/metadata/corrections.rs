use super::{Repository, db, invalid};
use aifina_core::ProblemDetails;
use aifina_core::{DocumentId, PrefixedUlid, QtyScaled11};
use aifina_ledger::domain::documents::Correction;
use rusqlite::OptionalExtension;
impl Repository<'_> {
    pub(super) async fn reversal_draft(&mut self, c: &Correction) -> Result<(), ProblemDetails> {
        let row = self
            .conn
            .query_row(
                include_str!("../../../sql/queries/metadata/lock_original.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    c.original.as_str(),
                    self.ctx.visible_direction_ids.as_str()
                ],
                |r| Ok((r.get::<_, String>(0)?,)),
            )
            .optional()
            .map_err(db)?;
        if row.as_ref().map(|r| r.0.as_str()) != Some("POSTED") {
            return Err(invalid("original is not posted or accessible"));
        }
        self.conn
            .execute(
                include_str!("../../../sql/queries/metadata/create_reversal.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    c.original.as_str(),
                    c.doc_id.as_str(),
                    c.date.to_string(),
                    self.now
                ],
            )
            .map_err(db)?;
        let lines = self
            .conn
            .prepare(include_str!(
                "../../../sql/queries/metadata/original_lines.sql"
            ))
            .map_err(db)?
            .query_map(
                rusqlite::params![self.ctx.org_id.as_str(), c.original.as_str()],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                },
            )
            .map_err(db)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db)?;
        for (line_no, qty, amount, tax, price, ext) in lines {
            let qty = QtyScaled11(
                qty.parse::<i128>()
                    .map_err(invalid)?
                    .checked_neg()
                    .ok_or_else(|| invalid("quantity overflow"))?,
            );
            let line = PrefixedUlid::generate("lin").map_err(invalid)?;
            self.conn
                .execute(
                    include_str!("../../../sql/queries/metadata/reverse_line.sql"),
                    rusqlite::params![
                        self.ctx.org_id.as_str(),
                        c.doc_id.as_str(),
                        line.as_str(),
                        line_no,
                        qty.raw().to_string(),
                        amount
                            .checked_neg()
                            .ok_or_else(|| invalid("amount overflow"))?,
                        tax.checked_neg().ok_or_else(|| invalid("tax overflow"))?,
                        ext,
                        price,
                        self.now
                    ],
                )
                .map_err(db)?;
        }
        Ok(())
    }
    pub(super) async fn mark_reversed(&mut self, id: &DocumentId) -> Result<(), ProblemDetails> {
        if self
            .conn
            .execute(
                include_str!("../../../sql/queries/metadata/reverse_original.sql"),
                rusqlite::params![self.ctx.org_id.as_str(), id.as_str()],
            )
            .map_err(db)?
            != 1
        {
            return Err(invalid("original already reversed"));
        }
        Ok(())
    }
}
