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
    pub studio_head:
        Arc<std::sync::Mutex<Option<aifina_studio::application::overlay_sandbox::ActiveRevision>>>,
    pub diligence: Option<aifina_store_sqlite::engines::art54_1_ru_registries::dossier::Completed>,
    pub migration: Option<aifina_migration::ingest::staging::Prepared>,
    pub migration_keyring: Option<Arc<dyn aifina_ports::ExternalRetentionKeyringPort>>,
    pub bfo: Option<Arc<aifina_store_sqlite::engines::bfo::Prepared>>,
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
        use aifina_store_sqlite::adapters::finbridge::service;
        if service::mutation(key) {
            return crate::adapters::finbridge::write(tx, ctx, key, payload, *now_ms)
                .await
                .map(MutationReceipt::Domain);
        }
        if aifina_store_sqlite::adapters::legal_evidence::command_ability(key).is_some() {
            return crate::adapters::legal_evidence::write(
                tx,
                ctx,
                key,
                payload,
                idempotency,
                self.diligence.as_ref(),
            )
            .await
            .map(MutationReceipt::Domain);
        }
        if aifina_store_sqlite::adapters::scenario::command(key) {
            return crate::adapters::scenario::write(tx, ctx, key, payload, idempotency, *now_ms)
                .await
                .map(MutationReceipt::Domain);
        }
        if key == aifina_store_sqlite::adapters::assistant_metering::WRITE {
            return crate::adapters::assistant_metering::apply(
                tx,
                ctx,
                *now_ms,
                self.license.as_deref(),
            )
            .await
            .map(MutationReceipt::Domain);
        }
        if key == aifina_store_sqlite::adapters::agent_events::RECORD {
            return crate::adapters::agent_events::append(tx, ctx, *now_ms)
                .await
                .map(MutationReceipt::Domain);
        }
        if let Some(data) = &self.migration {
            return crate::adapters::migration_ingest::write(
                tx,
                ctx,
                data,
                self.migration_keyring.as_deref(),
                *now_ms,
            )
            .await
            .map(MutationReceipt::Domain)
            .map_err(PgStoreError::Metadata);
        }
        if aifina_migration::opening::command(key) {
            let raw = aifina_core::canonicalize_jcs_string(payload)
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            return crate::adapters::onec_import::write(
                tx,
                self.migration_keyring.as_deref(),
                ctx,
                key,
                &raw,
                *now_ms,
            )
            .await
            .map(MutationReceipt::Domain)
            .map_err(PgStoreError::Metadata);
        }
        let conn = tx.conn();
        // Each domain dispatcher is boxed: inlined, their futures made every command future
        // above this point (HTTP middleware included) big enough to overflow a 2 MiB stack in
        // debug builds.
        use aifina_studio::application::overlay_sandbox::{PREVIEW, PUBLISH, ROLLBACK};
        if matches!(key.as_str(), PREVIEW | PUBLISH | ROLLBACK) {
            let head = metadata::studio_revision::change(
                conn,
                ctx,
                key,
                payload,
                current_pg_sandbox_mode(),
            )
            .await
            .map_err(PgStoreError::Metadata)?;
            let receipt = aifina_core::canonicalize_jcs_string(&head)
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            *self.studio_head.lock().unwrap_or_else(|e| e.into_inner()) = Some(head);
            return Ok(MutationReceipt::Domain(receipt));
        }
        if let Some(result) = Box::pin(journal::dispatch(
            conn,
            ctx,
            key,
            payload,
            idempotency,
            *now_ms,
        ))
        .await
        .map_err(PgStoreError::Metadata)?
        {
            return Ok(MutationReceipt::Domain(result));
        }
        if let Some(result) = Box::pin(settlement::dispatch(
            conn,
            ctx,
            key,
            payload,
            idempotency,
            *now_ms,
        ))
        .await
        .map_err(PgStoreError::Metadata)?
        {
            return Ok(MutationReceipt::Domain(result));
        }
        if let Some(result) = Box::pin(periods::dispatch(
            conn,
            ctx,
            key,
            payload,
            idempotency,
            *now_ms,
        ))
        .await
        .map_err(PgStoreError::Metadata)?
        {
            return Ok(MutationReceipt::Domain(result));
        }
        if crate::adapters::payroll::command_ability(key).is_some()
            && let Some(result) = Box::pin(crate::adapters::payroll::dispatch_with_keyring(
                self.payroll.as_deref(),
                conn,
                ctx,
                key,
                payload,
                idempotency,
                *now_ms,
                self.migration_keyring.as_deref(),
            ))
            .await
            .map_err(PgStoreError::Metadata)?
        {
            return Ok(MutationReceipt::Domain(result));
        }
        if let Some(result) = Box::pin(aifina_store_sqlite::engines::bfo::with_artifacts(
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
        ))
        .await
        .map_err(PgStoreError::Metadata)?
        {
            return Ok(MutationReceipt::Domain(result));
        }
        if let Some(result) = Box::pin(coa::dispatch(conn, ctx, key, payload, *now_ms))
            .await
            .map_err(PgStoreError::Metadata)?
        {
            return Ok(MutationReceipt::Chart(result));
        }
        Box::pin(metadata::dispatch(
            conn,
            ctx,
            key,
            payload,
            idempotency,
            *now_ms,
            current_pg_sandbox_mode(),
        ))
        .await
        .map_err(PgStoreError::Metadata)?;
        Ok(MutationReceipt::Metadata)
    }
}
