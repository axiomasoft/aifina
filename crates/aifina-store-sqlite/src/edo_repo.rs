//! Fenced worker transactions for the EDO mailbox.
use crate::{
    adapters::tax::transaction::Transaction, local_authority_anchor::LocalAuthorityAnchor,
    standalone_db_opener::SqliteLifecycleHost,
};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_pack_ru_connector::edo_commands::{Change, EdoWorkStore, Work, transition};
use aifina_ports::BoxFuture;
use aifina_tax::adapters::storage::failure;
use futures_util::FutureExt;
use std::sync::{Arc, RwLock};
/// Local worker store. The external seal must still match the active writer.
pub struct SqliteEdoStore(
    pub Arc<SqliteLifecycleHost>,
    pub Arc<RwLock<LocalAuthorityAnchor>>,
);
impl EdoWorkStore for SqliteEdoStore {
    fn apply<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        key: &'a str,
        change: Change,
    ) -> BoxFuture<'a, Result<Option<Work>, ProblemDetails>> {
        Box::pin(async move {
            crate::adapters::ru_tks::SqliteDeliveryStore(&self.0, &self.1)
                .with_writer(|conn| {
                    transition(&mut Transaction(conn), ctx, key, change)
                        .now_or_never()
                        .ok_or_else(|| failure("asynchronous SQLite work"))?
                })
                .await
        })
    }
}

/// Rebuild the original linked-only envelope table so incoming titles can await matching.
pub(crate) fn upgrade(
    conn: &rusqlite::Connection,
) -> Result<(), crate::standalone_db_opener::SqliteOpenError> {
    use crate::standalone_db_opener::SqliteOpenError;
    let err = |e: rusqlite::Error| SqliteOpenError::Backend(e.to_string());
    let old:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('doc_edo_envelope') WHERE name='document_id' AND [notnull]=1)",[],|r|r.get(0)).map_err(err)?;
    if old {
        conn.execute_batch("CREATE TABLE doc_edo_linked_envelope AS SELECT id,org_id,operator_code,box_id,document_id,counterparty_participant_id,message_id,entity_id FROM doc_edo_envelope; DROP TABLE doc_edo_envelope;").map_err(err)?;
    }
    conn.execute_batch(
        &aifina_schema_gen::edo_tables::upgrade_sql(false)
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?,
    )
    .map_err(err)?;
    if old {
        conn.execute_batch("INSERT INTO doc_edo_envelope(id,org_id,operator_code,box_id,document_id,counterparty_participant_id,message_id,entity_id) SELECT id,org_id,operator_code,box_id,document_id,counterparty_participant_id,message_id,entity_id FROM doc_edo_linked_envelope; DROP TABLE doc_edo_linked_envelope;").map_err(err)?;
    }
    Ok(())
}
