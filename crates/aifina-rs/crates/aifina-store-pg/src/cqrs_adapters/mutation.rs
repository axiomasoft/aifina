use crate::licensing::PgEntitlementStore;
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::TenantTx;
use aifina_core::TenantCtx;
use aifina_ports::ports::payroll::PayrollCommandHandler;
use serde_json::Value;
use std::sync::Arc;

use super::{authority::enforce_partner_tx2_tokens_in_tx, current_pg_sandbox_mode};
use crate::adapters::{coa, journal, metadata, month_close, periods, settlement};

/// Data shared across fenced retries of the same admitted command.
pub(super) struct TxCommand {
    pub bfo: Option<Arc<aifina_pack_ru_connector::bfo::Prepared>>,
    pub ctx: TenantCtx,
    pub key: String,
    pub payload: Value,
    pub idempotency: String,
    pub now_ms: i64,
    pub license: Option<Arc<PgEntitlementStore>>,
    pub payroll: Option<Arc<dyn PayrollCommandHandler>>,
    pub cp: Option<sqlx::PgPool>,
}

pub(super) enum MutationReceipt {
    Domain(String),
    Chart(String),
    Metadata,
}

impl TxCommand {
    pub(super) async fn execute(
        &self,
        tx: &mut TenantTx<'_>,
    ) -> Result<MutationReceipt, PgStoreError> {
        let Self {
            ctx,
            key,
            payload,
            idempotency,
            now_ms,
            ..
        } = self;
        enforce_partner_tx2_tokens_in_tx(tx, self.cp.as_ref(), ctx.org_id.as_str(), payload)
            .await?;
        let epoch = match &self.license {
            Some(store) => {
                store
                    .enforce_command_in_tx(tx, ctx, key, payload, now_ms / 1000)
                    .await?
            }
            None => None,
        };
        let conn = tx.conn();
        if let Some(result) = journal::dispatch(conn, ctx, key, payload, idempotency, *now_ms)
            .await
            .map_err(PgStoreError::Metadata)?
        {
            return Ok(MutationReceipt::Domain(result));
        }
        if let Some(result) = settlement::dispatch(conn, ctx, key, payload, idempotency, *now_ms)
            .await
            .map_err(PgStoreError::Metadata)?
        {
            return Ok(MutationReceipt::Domain(result));
        }
        if let Some(result) = periods::dispatch(conn, ctx, key, payload, idempotency, *now_ms)
            .await
            .map_err(PgStoreError::Metadata)?
        {
            return Ok(MutationReceipt::Domain(result));
        }
        if let Some(result) = aifina_pack_ru_connector::bfo::with_artifacts(
            self.bfo.clone(),
            month_close::dispatch_or_payroll(
                self.payroll.as_deref(),
                conn,
                ctx,
                key,
                payload,
                idempotency,
                *now_ms,
                epoch,
            ),
        )
        .await
        .map_err(PgStoreError::Metadata)?
        {
            return Ok(MutationReceipt::Domain(result));
        }
        if let Some(result) = coa::dispatch(conn, ctx, key, payload, *now_ms)
            .await
            .map_err(PgStoreError::Metadata)?
        {
            return Ok(MutationReceipt::Chart(result));
        }
        metadata::dispatch(
            conn,
            ctx,
            key,
            payload,
            idempotency,
            *now_ms,
            current_pg_sandbox_mode(),
        )
        .await
        .map_err(PgStoreError::Metadata)?;
        Ok(MutationReceipt::Metadata)
    }
}
