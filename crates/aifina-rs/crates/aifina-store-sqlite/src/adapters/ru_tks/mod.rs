//! TKS migration and post-commit delivery under the active writer fence.
pub(crate) const MIGRATION: &str = include_str!(
    "../../../../../../../packs/ru/connector/migrations/sqlite/0017_ru_tks_submission_outbox_docflow_demands.sql"
);
use crate::{
    local_authority_anchor::LocalAuthorityAnchor, standalone_db_opener::SqliteLifecycleHost,
};
use aifina_core::{ProblemDetails, TaxId, TenantCtx};
use aifina_pack_ru_connector::tks::delivery::{Claim, DeliveryStore, Transition, transition};
pub use aifina_pack_ru_connector::tks::{approval, submission_orchestrator};
use aifina_tax::adapters::storage::failure;
use futures_util::FutureExt;
use std::sync::RwLock;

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
