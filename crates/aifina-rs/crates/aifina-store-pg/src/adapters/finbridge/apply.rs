use super::*;
use crate::adapters::{coa::PgCoaRepository, tax::transaction::Transaction};
use aifina_ledger::domain::journal::sealed::SealedGroup;
use aifina_pack_ru_connector::vat::rounded_advance::RegisteredAdvance;
use aifina_store_sqlite::adapters::finbridge::{AdvanceRegister, JournalEvent, JournalTx};

impl JournalTx for Transaction<'_> {
    const SHARE_ROW_LOCK: &'static str = " FOR SHARE OF l";
    async fn serialize(&mut self, keys: &[String]) -> Result<(), ProblemDetails> {
        crate::adapters::settlement::locks::acquire_contract_advisory_locks(self.0, keys).await
    }
    const STANDALONE: bool = false;
    async fn register_advance(
        &mut self,
        ctx: &TenantCtx,
        register: &AdvanceRegister<'_>,
        now: i64,
    ) -> Result<RegisteredAdvance, ProblemDetails> {
        let driver =
            crate::adapters::ru_vat::PgVatDriver::with_ctx(self.0, ctx, register.reference());
        register.write(driver, ctx, now, Self::STANDALONE).await
    }
    async fn vat(
        &mut self,
        ctx: &TenantCtx,
        op: &str,
        body: &serde_json::Value,
        key: &str,
        now: i64,
    ) -> Result<Option<String>, ProblemDetails> {
        crate::adapters::ru_vat::command(self.0, ctx, op, body, key, now).await
    }
    async fn post(
        &mut self,
        ctx: &TenantCtx,
        event: &JournalEvent<'_>,
        key: &str,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        let group = event
            .group(&mut PgCoaRepository::new(self.0), ctx, now)
            .await?;
        crate::adapters::journal::commit_document(self.0, ctx, group, key, now).await
    }
}

pub(crate) async fn write(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    key: &str,
    body: &serde_json::Value,
    now: i64,
) -> Result<String, crate::PgStoreError> {
    authorize(ctx, key).map_err(crate::PgStoreError::Metadata)?;
    verify_principal(tx, ctx).map_err(crate::PgStoreError::Metadata)?;
    let raw = aifina_core::canonicalize_jcs_string(body)
        .map_err(|e| crate::PgStoreError::Backend(e.to_string()))?;
    FinBridgeStore::bind(Transaction(tx.conn()), ctx)
        .await
        .map_err(crate::PgStoreError::Metadata)?
        .apply(ctx, key, &raw, now)
        .await
        .map_err(crate::PgStoreError::Metadata)
}
