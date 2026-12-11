use super::{SqliteLocalCommandBus, write_problem};
use aifina_core::ProblemDetails;
use aifina_store_sqlite::standalone_db_opener::LocalImmediateTx;
use std::collections::BTreeMap;

impl SqliteLocalCommandBus {
    pub(super) fn commit_with_seal(&self, tx: LocalImmediateTx) -> Result<(), ProblemDetails> {
        let (new_effect_seq, doc_numbers) = {
            let conn = tx.conn().map_err(write_problem)?;
            conn.execute(
                "UPDATE _aifina_authority_state SET effect_seq = effect_seq + 1 WHERE id = 1;",
                [],
            )
            .map_err(write_problem)?;

            let eff: i64 = conn
                .query_row(
                    "SELECT effect_seq FROM _aifina_authority_state WHERE id = 1;",
                    [],
                    |r| r.get(0),
                )
                .map_err(write_problem)?;

            let mut docs = BTreeMap::new();
            let mut stmt = conn
                .prepare("SELECT series_key, last_number FROM sys_doc_sequence;")
                .map_err(write_problem)?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                .map_err(write_problem)?;
            for row in rows {
                let (k, v) = row.map_err(write_problem)?;
                docs.insert(k, corrupt_counter(v, "sys_doc_sequence.last_number")?);
            }
            (
                corrupt_counter(eff, "_aifina_authority_state.effect_seq")?,
                docs,
            )
        };

        // A failed seal rolls back SQLite. Once the seal advances, a failed SQLite
        // commit must fence this writer just as a stale database is fenced on reopen.
        let Some(sk) = &self.authority_signing_key else {
            drop(tx);
            return Err(ProblemDetails::from_code(
                "aifina.storage.authority_seal_update_failed",
                "authority signing key unavailable; refusing unsealed SQLite commit",
            )
            .with_status(423));
        };
        {
            let mut anchor = self.authority.write().unwrap_or_else(|e| e.into_inner());
            anchor.assert_write_allowed()?;
            if let Err(e) = anchor.record_commit_high_water(new_effect_seq, &doc_numbers, sk) {
                drop(anchor);
                drop(tx);
                return Err(ProblemDetails::from_code(
                    "aifina.storage.authority_seal_update_failed",
                    e.to_string(),
                )
                .with_status(500));
            }
        }

        if let Err(e) = tx.commit() {
            let mut anchor = self.authority.write().unwrap_or_else(|e| e.into_inner());
            anchor.fence_after_commit_failure(format!(
                "write-ahead seal.jcs advanced to effect_seq={new_effect_seq} before SQLite COMMIT failed: {e}"
            ));
            return Err(write_problem(e));
        }

        Ok(())
    }
}

/// Converts a persisted authority counter. A negative value means the database is corrupt, and
/// sealing it as `0` would move the authority high-water mark backwards.
fn corrupt_counter(value: i64, column: &str) -> Result<u64, ProblemDetails> {
    u64::try_from(value).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.storage.authority_seal_invalid",
            format!("negative authority counter {value} in {column}"),
        )
        .with_status(423)
    })
}

#[cfg(test)]
mod counter_tests {
    use super::corrupt_counter;

    #[test]
    fn negative_counters_are_rejected_not_reset_to_zero() {
        assert_eq!(corrupt_counter(7, "effect_seq").ok(), Some(7));
        let err = corrupt_counter(-1, "effect_seq").err();
        assert_eq!(err.as_ref().map(|e| e.status), Some(423));
    }
}
