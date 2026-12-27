use super::*;
use crate::adapters::{coa::PgCoaRepository, tax::transaction::Transaction};
use aifina_ledger::domain::journal::sealed::SealedGroup;
use aifina_store_sqlite::adapters::finbridge::{
    AdvanceRegister, JournalEvent, JournalTx, SettlementRegister,
};
use aifina_store_sqlite::engines::vat::rounded_advance::RegisteredAdvance;

impl JournalTx for Transaction<'_> {
    const BANK_LEDGER_ACCOUNT: &'static str =
        <Self as aifina_store_sqlite::engines::bank::statement::StatementStore>::BANK_LEDGER_ACCOUNT;
    const SHARE_ROW_LOCK: &'static str = " FOR SHARE OF l";
    async fn serialize(&mut self, keys: &[String]) -> Result<(), ProblemDetails> {
        crate::adapters::settlement::locks::acquire_contract_advisory_locks(self.0, keys).await
    }
    async fn reclassify_vat(
        &mut self,
        ctx: &TenantCtx,
        batch: &aifina_ledger::domain::settlement::SettlementBatch,
        key: &str,
    ) -> Result<(), ProblemDetails> {
        let driver = crate::adapters::ru_vat::PgVatDriver::with_ctx(self.0, ctx, key);
        aifina_store_sqlite::engines::vat::sql_repo::SqlRuVatRepo(driver)
            .project_settlement_vat(batch)
            .await
    }
    async fn settlement_books(
        &mut self,
        ctx: &TenantCtx,
        register: &SettlementRegister<'_>,
        now: i64,
    ) -> std::result::Result<(), aifina_core::ProblemDetails> {
        let driver =
            crate::adapters::ru_vat::PgVatDriver::with_ctx(self.0, ctx, register.reference());
        register.write(driver, ctx, now).await
    }
    async fn reverse(
        &mut self,
        ctx: &TenantCtx,
        cmd: aifina_ledger::application::red_storno_service::ReverseCommand,
        key: &str,
        now: i64,
    ) -> std::result::Result<SealedGroup, aifina_core::ProblemDetails> {
        let mut repo = crate::adapters::journal::Repository {
            conn: self.0,
            ctx,
            now,
            soft_override: false,
            request_hash: aifina_core::jcs_sha256_hex(&cmd).map_err(|e| {
                aifina_core::ProblemDetails::from_code("aifina.finbridge.storage", e.to_string())
            })?,
            key,
        };
        aifina_ledger::application::red_storno_service::RedStornoService::reverse(
            &mut repo, cmd, now,
        )
        .await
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

/// Bind subscription write admission to the current PG19 transaction scope and
/// serialize FinBridge mutations (including `OWNER_CONTROL` and cached idempotency
/// replay) via the dedicated `owner_fence_lock` acquired before `enforce_command_in_tx`
/// and `lock_close` (strict acyclic lock hierarchy).
pub async fn verify_tx_owner(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    key: &str,
) -> Result<(), ProblemDetails> {
    use aifina_store_sqlite::adapters::finbridge::service;
    if !service::mutation(key) {
        return Ok(());
    }
    authorize(ctx, key)?;
    verify_principal(tx, ctx)?;
    admit_storage(tx).await?;
    FinBridgeStore::bind(Transaction(tx.conn()), ctx)
        .await?
        .verify_tx_owner(ctx, key)
        .await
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
    admit_storage(tx)
        .await
        .map_err(crate::PgStoreError::Metadata)?;
    let raw = aifina_core::canonicalize_jcs_string(body)
        .map_err(|e| crate::PgStoreError::Backend(e.to_string()))?;
    FinBridgeStore::bind(Transaction(tx.conn()), ctx)
        .await
        .map_err(crate::PgStoreError::Metadata)?
        .apply(ctx, key, &raw, now)
        .await
        .map_err(crate::PgStoreError::Metadata)
}
