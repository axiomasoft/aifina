use super::{Repository, db, invalid};
use aifina_core::ProblemDetails;
use aifina_ledger::domain::balance::{Resource, SLOT_COUNT, distribute, probe_slot};
impl Repository<'_> {
    pub(super) async fn adjust_slots(
        &mut self,
        key: &Resource,
        delta: i64,
        idempotency: &str,
    ) -> Result<(), ProblemDetails> {
        if delta < 0
            && let Some(expense) = delta.checked_neg()
        {
            sqlx::query(include_str!("../../../sql/queries/metadata/save_probe.sql"))
                .execute(&mut *self.conn)
                .await
                .map_err(db)?
                .rows_affected();
            let changed = sqlx::query(include_str!(
                "../../../sql/queries/metadata/debit_stripe.sql"
            ))
            .bind(self.ctx.org_id.as_str())
            .bind(key.scope_kind.key())
            .bind(key.warehouse_id.as_str())
            .bind(key.item_variant_id.as_str())
            .bind(probe_slot(idempotency, key) as i64)
            .bind(expense)
            .execute(&mut *self.conn)
            .await
            .map_err(db)?
            .rows_affected();
            if changed == 0 {
                sqlx::query(include_str!("../../../sql/queries/metadata/undo_probe.sql"))
                    .execute(&mut *self.conn)
                    .await
                    .map_err(db)?
                    .rows_affected();
            }
            sqlx::query(include_str!(
                "../../../sql/queries/metadata/release_probe.sql"
            ))
            .execute(&mut *self.conn)
            .await
            .map_err(db)?
            .rows_affected();
            if changed == 1 {
                return Ok(());
            }
        }
        if delta > 0 {
            sqlx::query(include_str!(
                "../../../sql/queries/metadata/initialize_stripes.sql"
            ))
            .bind(self.ctx.org_id.as_str())
            .bind(key.scope_kind.key())
            .bind(key.warehouse_id.as_str())
            .bind(key.item_variant_id.as_str())
            .bind(SLOT_COUNT as i64)
            .execute(&mut *self.conn)
            .await
            .map_err(db)?;
        }
        let rows = sqlx::query_as::<_, (i64, i64)>(include_str!(
            "../../../sql/queries/metadata/lock_stripes.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(key.scope_kind.key())
        .bind(key.warehouse_id.as_str())
        .bind(key.item_variant_id.as_str())
        .fetch_all(&mut *self.conn)
        .await
        .map_err(db)?;
        let mut balances = [0; SLOT_COUNT];
        if !rows.is_empty() && rows.len() != SLOT_COUNT {
            return Err(invalid("incomplete availability stripes"));
        }
        for (i, (slot, v)) in rows.into_iter().enumerate() {
            if slot != i as i64 {
                return Err(invalid("invalid stripe order"));
            }
            balances[i] = v;
        }
        let (slots, values): (Vec<i64>, Vec<i64>) = distribute(balances, delta)?
            .into_iter()
            .enumerate()
            .filter(|(slot, v)| *v != balances[*slot])
            .map(|(slot, v)| (slot as i64, v))
            .unzip();
        if !slots.is_empty() {
            sqlx::query(include_str!(
                "../../../sql/queries/metadata/write_stripes.sql"
            ))
            .bind(self.ctx.org_id.as_str())
            .bind(key.scope_kind.key())
            .bind(key.warehouse_id.as_str())
            .bind(key.item_variant_id.as_str())
            .bind(&slots)
            .bind(&values)
            .execute(&mut *self.conn)
            .await
            .map_err(db)?;
        }
        Ok(())
    }
}
