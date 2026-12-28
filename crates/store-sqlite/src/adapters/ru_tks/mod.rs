//! TKS migration and post-commit delivery under the active writer fence.
pub(crate) fn migration() -> Result<String, aifina_schema_gen::SchemaGenError> {
    let mut sql = aifina_schema_gen::ru_tks_tables::upgrade_sql(false)?;
    sql.push_str(&aifina_schema_gen::ru_tks_receipt_history_tables::upgrade_sql(
        false,
    )?);
    Ok(sql)
}

/// Applies the idempotent `0020_ru_tks_receipt_history.sql` forward upgrade inside the caller's
/// active SQLite writer transaction, preserving legacy `ru_tks_docflow` rows as
/// `UNVERIFIED_LEGACY` (`schema_version = 1`, `NULL` evidence columns).
pub fn apply_ru_tks_receipt_history_migration(
    conn: &rusqlite::Connection,
) -> Result<(), crate::standalone_db_opener::SqliteOpenError> {
    if conn.is_autocommit() {
        return Err(crate::standalone_db_opener::SqliteOpenError::Backend(
            "ru_tks receipt history upgrade requires an active writer transaction".into(),
        ));
    }
    let sql = aifina_schema_gen::ru_tks_receipt_history_tables::upgrade_sql(false)
        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
    conn.execute_batch(&sql)
        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))
}
use crate::engines::tks::delivery::{Claim, DeliveryStore, Transition, transition};
pub use crate::engines::tks::{approval, submission_orchestrator};
use crate::{
    local_authority_anchor::LocalAuthorityAnchor, standalone_db_opener::SqliteLifecycleHost,
};
use futures_util::FutureExt;
use aifina_core::{ProblemDetails, TaxId, TenantCtx};
use std::sync::RwLock;
use aifina_tax::adapters::storage::failure;

/// Native worker checks the external seal and the database writer epoch under BEGIN IMMEDIATE.
pub struct SqliteDeliveryStore<'a>(
    pub &'a SqliteLifecycleHost,
    pub &'a RwLock<LocalAuthorityAnchor>,
);
impl DeliveryStore for SqliteDeliveryStore<'_> {
    async fn transition(
        &self,
        ctx: &TenantCtx,
        id: &TaxId,
        change: Transition,
        now: i64,
    ) -> Result<Claim, ProblemDetails> {
        self.with_writer(|conn| {
            transition(
                &mut super::tax::transaction::Transaction(conn),
                ctx,
                id,
                change,
                now,
            )
            .now_or_never()
            .ok_or_else(|| failure("asynchronous SQLite storage"))?
        })
        .await
    }
}
impl SqliteDeliveryStore<'_> {
    pub(crate) async fn with_writer<T>(
        &self,
        op: impl FnOnce(&rusqlite::Connection) -> Result<T, ProblemDetails>,
    ) -> Result<T, ProblemDetails> {
        let tx = self.0.begin_immediate_write().await.map_err(failure)?;
        let conn = tx.conn().map_err(failure)?;
        let anchor = self
            .1
            .read()
            .map_err(|_| failure("authority lock unavailable"))?;
        anchor.assert_write_allowed()?;
        let (epoch, lineage): (i64, String) = conn
            .query_row(
                "SELECT writer_epoch,active_lineage_id FROM _aifina_authority_state WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(failure)?;
        if u64::try_from(epoch).ok() != Some(anchor.seal().expected_writer_epoch)
            || lineage != anchor.seal().active_lineage_id
        {
            return Err(ProblemDetails::from_code(
                "aifina.sys.placement_fenced",
                "local writer changed",
            )
            .with_status(409));
        }

        let result = op(conn)?;
        tx.commit().map_err(failure)?;
        Ok(result)
    }
}

pub(crate) mod bfo;

#[cfg(test)]
mod receipt_history_tests;
