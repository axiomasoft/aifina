use super::{Repository, db, invalid};
use aifina_core::ProblemDetails;
use aifina_core::{BusinessDate, CurrencyCode, PrefixedUlid};
use aifina_ledger::domain::balance::Resource;
use serde::Deserialize;
/// Aggregate the committed prefix of one resource and direction at month end.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct MonthClose {
    resource: Resource,
    direction_id: PrefixedUlid,
    currency: CurrencyCode,
    through: BusinessDate,
}
impl Repository<'_> {
    pub(super) async fn checkpoint(&mut self, c: MonthClose) -> Result<(), ProblemDetails> {
        let MonthClose {
            resource: r,
            direction_id: direction,
            currency,
            through,
        } = c;
        if through.inner().day() != through.inner().days_in_month() {
            return Err(invalid("checkpoint must be at month end"));
        }
        if !(self.ctx.visible_direction_ids == "*"
            || self
                .ctx
                .visible_direction_ids
                .split(',')
                .any(|s| s == direction.as_str()))
        {
            return Err(invalid("direction unavailable"));
        }
        // Select rows and watermark in one statement snapshot. The org clock orders commits.
        let rows = self
            .conn
            .prepare_cached(include_str!(
                "../../../sql/queries/metadata/checkpoint_movements.sql"
            ))
            .map_err(db)?
            .query_map(
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    r.scope_kind.key(),
                    r.warehouse_id.as_str(),
                    r.item_variant_id.as_str(),
                    direction.as_str(),
                    currency.as_str(),
                    through.to_string()
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .map_err(db)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db)?;
        let start = through.inner().first_of_month().to_string();
        let (mut opening, mut incoming, mut outgoing, mut watermark) =
            (0_i128, 0_i128, 0_i128, 0_i64);
        for (day, seq, amount) in rows {
            watermark = watermark.max(seq);
            if day < start {
                opening = opening
                    .checked_add(i128::from(amount))
                    .ok_or_else(|| invalid("opening overflow"))?;
            } else if amount >= 0 {
                incoming = incoming
                    .checked_add(i128::from(amount))
                    .ok_or_else(|| invalid("turnover overflow"))?;
            } else {
                outgoing = outgoing
                    .checked_sub(i128::from(amount))
                    .ok_or_else(|| invalid("turnover overflow"))?;
            }
        }
        let closing = opening
            .checked_add(incoming)
            .and_then(|v| v.checked_sub(outgoing))
            .ok_or_else(|| invalid("closing overflow"))?;
        self.conn
            .execute(
                include_str!("../../../sql/queries/metadata/close_month.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    r.scope_kind.key(),
                    r.warehouse_id.as_str(),
                    r.item_variant_id.as_str(),
                    direction.as_str(),
                    currency.as_str(),
                    through.to_string(),
                    i64::try_from(opening).map_err(invalid)?,
                    i64::try_from(incoming).map_err(invalid)?,
                    i64::try_from(outgoing).map_err(invalid)?,
                    i64::try_from(closing).map_err(invalid)?,
                    watermark
                ],
            )
            .map_err(db)?;
        Ok(())
    }
}
