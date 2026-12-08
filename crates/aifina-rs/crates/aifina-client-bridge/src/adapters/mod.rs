//! Native semantic query adapter and host payroll handler wiring for the encrypted standalone store.

use std::sync::Arc;

use aifina_config_payroll::adapters::PayrollHandler;
use aifina_config_payroll::application::hr::HrVaultKeys;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::ports::payroll::PayrollCommandHandler;
use aifina_ports::{BoxFuture, QueryPage, QueryRequest, SemanticQuery};
use aifina_store_sqlite::standalone_db_opener::{SqliteLifecycleHost, SqliteOpenError};
use sha2::{Digest, Sha256};

/// Derives host-bound HR vault keys deterministically from the standalone authority key.
#[must_use]
pub(crate) fn build_payroll_handler(host_secret: &[u8; 32]) -> Arc<dyn PayrollCommandHandler> {
    let derive = |tag: &[u8]| -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(host_secret);
        h.update(tag);
        h.finalize().into()
    };
    Arc::new(PayrollHandler::new(HrVaultKeys {
        bik_master: derive(b"aifina.payroll.bik_master.v1"),
        operational_dek: derive(b"aifina.payroll.op_dek.v1"),
        statutory_dek: derive(b"aifina.payroll.stat_dek.v1"),
    }))
}

pub(crate) struct NativeSemanticQuery(pub(crate) Arc<SqliteLifecycleHost>);

impl SemanticQuery for NativeSemanticQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            let map_err =
                |e: aifina_store_sqlite::rusqlite::Error| SqliteOpenError::Backend(e.to_string());
            if aifina_store_sqlite::adapters::payroll::reads::query_ability(&q.view_key).is_some() {
                let (ctx_c, key, filters) = (ctx.clone(), q.view_key.clone(), q.filters.clone());
                let now_ms = jiff::Timestamp::now().as_millisecond();
                if key == "hr.pii_vault.reveal" {
                    let tx = self.0.begin_immediate_write().await.map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                    })?;
                    let page = {
                        let conn = tx.conn().map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.infra.sqlite_write_failed",
                                e.to_string(),
                            )
                        })?;
                        aifina_store_sqlite::adapters::payroll::reads::query(
                            conn, &ctx_c, &key, &filters, now_ms,
                        )?
                    };
                    tx.commit().map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                    })?;
                    return Ok(page);
                }
                return self
                    .0
                    .with_reader(move |conn| {
                        let tx = conn.unchecked_transaction().map_err(map_err)?;
                        let page = aifina_store_sqlite::adapters::payroll::reads::query(
                            &tx, &ctx_c, &key, &filters, now_ms,
                        );
                        tx.commit().map_err(map_err)?;
                        Ok(page)
                    })
                    .await
                    .map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
                    })?;
            }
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
                    let tx = conn.unchecked_transaction().map_err(map_err)?;
                    let page = aifina_store_sqlite::adapters::metadata::query_metadata(
                        &tx, &ctx, false, view,
                    );
                    tx.commit().map_err(map_err)?;
                    Ok(page)
                })
                .await
                .map_err(|e| {
                    ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
                })?
        })
    }
}
