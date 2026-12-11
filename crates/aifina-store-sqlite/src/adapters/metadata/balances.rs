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
            self.conn
                .execute(
                    include_str!("../../../sql/queries/metadata/save_probe.sql"),
                    rusqlite::params![],
                )
                .map_err(db)?;
            let changed = self
                .conn
                .execute(
                    include_str!("../../../sql/queries/metadata/debit_stripe.sql"),
                    rusqlite::params![
                        self.ctx.org_id.as_str(),
                        key.scope_kind.key(),
                        key.warehouse_id.as_str(),
                        key.item_variant_id.as_str(),
                        probe_slot(idempotency, key) as i64,
                        expense
                    ],
                )
                .map_err(db)?;
            if changed == 0 {
                self.conn
                    .execute(
                        include_str!("../../../sql/queries/metadata/undo_probe.sql"),
                        rusqlite::params![],
                    )
                    .map_err(db)?;
            }
            self.conn
                .execute(
                    include_str!("../../../sql/queries/metadata/release_probe.sql"),
                    rusqlite::params![],
                )
                .map_err(db)?;
            if changed == 1 {
                return Ok(());
            }
        }
        if delta > 0 {
            // Prepared once: in-process SQLite has no per-row round trip, only parse cost.
            let mut init = self
                .conn
                .prepare_cached(include_str!(
                    "../../../sql/queries/metadata/initialize_stripe.sql"
                ))
                .map_err(db)?;
            for slot in 0..SLOT_COUNT {
                init.execute(rusqlite::params![
                    self.ctx.org_id.as_str(),
                    key.scope_kind.key(),
                    key.warehouse_id.as_str(),
                    key.item_variant_id.as_str(),
                    slot as i64
                ])
                .map_err(db)?;
            }
        }
        let rows = self
            .conn
            .prepare_cached(include_str!(
                "../../../sql/queries/metadata/lock_stripes.sql"
            ))
            .map_err(db)?
            .query_map(
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    key.scope_kind.key(),
                    key.warehouse_id.as_str(),
                    key.item_variant_id.as_str()
                ],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .map_err(db)?
            .collect::<Result<Vec<_>, _>>()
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
        let mut write = self
            .conn
            .prepare_cached(include_str!(
                "../../../sql/queries/metadata/write_stripe.sql"
            ))
            .map_err(db)?;
        for (slot, v) in distribute(balances, delta)?.into_iter().enumerate() {
            if v != balances[slot] {
                write
                    .execute(rusqlite::params![
                        self.ctx.org_id.as_str(),
                        key.scope_kind.key(),
                        key.warehouse_id.as_str(),
                        key.item_variant_id.as_str(),
                        slot as i64,
                        v
                    ])
                    .map_err(db)?;
            }
        }
        Ok(())
    }
}
