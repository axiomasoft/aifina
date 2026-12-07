//! Native semantic query adapter for the encrypted standalone store.
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{BoxFuture, QueryPage, QueryRequest, SemanticQuery};
use aifina_store_sqlite::standalone_db_opener::SqliteLifecycleHost;
use std::sync::Arc;
pub(crate) struct NativeSemanticQuery(pub(crate) Arc<SqliteLifecycleHost>);
impl SemanticQuery for NativeSemanticQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            let filters_json = aifina_core::canonicalize_jcs_string(&q.filters).map_err(|e| {
                ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
            })?;
            let view = aifina_ledger::adapters::queries::query(&q.view_key, &filters_json)?
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.metadata.unknown_operation",
                        "Unknown metadata view",
                    )
                    .with_status(404)
                })?;
            let ctx = ctx.clone();
            self.0
                .with_reader(move |conn| {
                    let map = |e: aifina_store_sqlite::rusqlite::Error| {
                        aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(
                            e.to_string(),
                        )
                    };
                    let tx = conn.unchecked_transaction().map_err(map)?;
                    let page = aifina_store_sqlite::adapters::metadata::query_metadata(
                        &tx, &ctx, false, view,
                    );
                    tx.commit().map_err(map)?;
                    Ok(page)
                })
                .await
                .map_err(|e| {
                    ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
                })?
        })
    }
}
