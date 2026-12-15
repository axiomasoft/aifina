//! Native configuration host. The PG adapter uses the existing transactional receipt dispatcher.
use super::*;
use aifina_core::{CommandReceiptId, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ledger::adapters::queries::MetadataQuery;
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_store_sqlite::{
    adapters::metadata::query_metadata, standalone_db_opener::SqliteLifecycleHost,
};
use std::sync::Arc;

/// Offline composition using the encrypted lifecycle host and an injected clock.
pub struct LocalEnterprise(pub Arc<SqliteLifecycleHost>, pub fn() -> i64);

fn unavailable(_: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code("aifina.storage.unavailable", "Local storage unavailable")
        .with_status(503)
}
impl CommandBus for LocalEnterprise {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt>> {
        Box::pin(async move {
            let command = cmd.command_key.as_str();
            aifina_tax::adapters::dispatch::authorize(ctx, command_ability(command), true)?;
            let mut tx = self.0.begin_immediate_write().await.map_err(unavailable)?;
            tx.verify_org(ctx).await?;
            let org = ctx.org_id.as_str();
            let hash = jcs_sha256_hex(&(command, &cmd.payload)).map_err(invalid)?;
            let idem = format!("{command}/{}", cmd.idempotency_key);
            let prior=tx.query_rows("SELECT result_json,payload_sha256 FROM cmd_receipt WHERE org_id=$1 AND idempotency_key=$2",
                vec![org.into(),idem.as_str().into()]).await?;
            if let Some(row) = prior.first() {
                if row.text("payload_sha256")? != hash {
                    return Err(conflict("aifina.idempotency.fingerprint_mismatch"));
                }
                let mut receipt: CommandReceipt =
                    serde_json::from_str(row.text("result_json")?).map_err(invalid)?;
                receipt.idempotency_replayed = true;
                return Ok(receipt);
            }
            let now = (self.1)();
            let invoice = invoice_source(command, &cmd.payload)?;
            if let Some(id) = &invoice
                && query_metadata(
                    tx.conn().map_err(unavailable)?,
                    ctx,
                    false,
                    MetadataQuery::Document(id.clone()),
                )?
                .data
                .is_null()
            {
                return Err(missing());
            }
            dispatch(
                &mut tx,
                ctx,
                command,
                &cmd.payload,
                now,
                false,
                invoice.as_ref(),
            )
            .await?;
            let receipt = CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 201,
                data: cmd.payload,
                idempotency_replayed: false,
            };
            tx.execute("INSERT INTO cmd_receipt(org_id,id,command_type,idempotency_key,payload_sha256,status,status_code,result_json,created_at,updated_at)
                VALUES($1,$2,$3,$4,$5,'COMPLETED',201,$6,$7,$7)",
                vec![org.into(),receipt.cmd_receipt_id.as_str().into(),command.into(),idem.into(),hash.into(),canonicalize_jcs_string(&receipt).map_err(invalid)?.into(),now.into()]).await?;
            tx.commit().map_err(unavailable)?;
            Ok(receipt)
        })
    }
}
impl SemanticQuery for LocalEnterprise {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage>> {
        Box::pin(async move {
            let mut tx = self.0.begin_immediate_write().await.map_err(unavailable)?;
            let page = query(&mut tx, ctx, q, false).await?;
            tx.commit().map_err(unavailable)?;
            Ok(page)
        })
    }
}
