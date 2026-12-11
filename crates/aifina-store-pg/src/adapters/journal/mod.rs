//! Transaction-bound journal writer, historical reader and rollups.
mod entries;
mod history_tables;
mod migration;
mod recovery;
mod rollups;
mod storno;
mod tax_history;
pub use migration::apply_journal_migration;

/// Tenant-scoped SKD turnover reads and background compaction.
pub mod analytics;
mod reads;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ledger::adapters::journal;
pub(crate) use reads::query;
use serde_json::Value;

pub(crate) struct Repository<'a> {
    pub(crate) conn: &'a mut sqlx::PgConnection,
    pub(crate) ctx: &'a TenantCtx,
    pub(crate) now: i64,
    pub(crate) soft_override: bool,
    pub(crate) request_hash: String,
    pub(crate) key: &'a str,
}
use aifina_ledger::adapters::storage_errors::journal as db;
/// Execute a registered journal command in the caller's receipt transaction.
pub async fn dispatch(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now: i64,
) -> Result<Option<String>, ProblemDetails> {
    if journal::ability(key).is_none() {
        return Ok(None);
    }
    let mut repo = Repository {
        conn,
        ctx,
        now,
        soft_override: key == aifina_ledger::adapters::periods::SOFT_POST,
        request_hash: jcs_sha256_hex(payload).map_err(db)?,
        key: idempotency,
    };
    journal::dispatch(
        &mut repo,
        key,
        &canonicalize_jcs_string(payload).map_err(db)?,
        now,
    )
    .await
}

pub(crate) fn receipt_envelope(
    envelope: &str,
    result: &str,
) -> Result<String, crate::PgStoreError> {
    let error = |e: serde_json::Error| crate::PgStoreError::Backend(e.to_string());
    let mut body: Value = serde_json::from_str(envelope).map_err(error)?;
    body["data"] = serde_json::from_str(result).map_err(error)?;
    canonicalize_jcs_string(&body).map_err(|e| crate::PgStoreError::Backend(e.to_string()))
}

pub(crate) async fn commit_document(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    group: aifina_ledger::domain::journal::PostingGroup,
    key: &str,
    now: i64,
) -> Result<aifina_ledger::domain::journal::sealed::SealedGroup, ProblemDetails> {
    let mut repo = Repository {
        conn,
        ctx,
        now,
        soft_override: false,
        request_hash: jcs_sha256_hex(&group).map_err(db)?,
        key,
    };
    aifina_ledger::application::posting_pipeline::PostingPipeline::commit_posting_group(
        &mut repo, group, now,
    )
    .await
}
