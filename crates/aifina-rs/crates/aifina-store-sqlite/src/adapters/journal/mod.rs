//! Transaction-bound journal writer, historical reader and rollups.
mod entries;
mod history_tables;
mod migration;
mod recovery;
mod rollups;
mod storno;
mod tax_history;
pub use migration::apply_journal_migration;
pub(crate) use migration::protect_ceiling;
/// Tenant-scoped SKD turnover reads and background compaction.
pub mod analytics;
mod reads;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ledger::adapters::journal;
use futures_util::FutureExt;
pub(crate) use reads::query;
use serde_json::Value;
pub(crate) struct Repository<'a> {
    pub(crate) conn: &'a rusqlite::Connection,
    pub(crate) ctx: &'a TenantCtx,
    pub(crate) now: i64,
    pub(crate) soft_override: bool,
    pub(crate) request_hash: String,
    pub(crate) key: &'a str,
}
use aifina_ledger::adapters::storage_errors::journal as db;
/// Execute a registered journal command in the caller's receipt transaction.
pub fn dispatch(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now: i64,
) -> Result<Option<String>, ProblemDetails> {
    if journal::ability(key).is_none() {
        return Ok(None);
    }
    if conn.is_autocommit() {
        return Err(db("journal write requires an active receipt transaction"));
    }
    let mut repo = Repository {
        conn,
        ctx,
        now,
        soft_override: key == aifina_ledger::adapters::periods::SOFT_POST,
        request_hash: jcs_sha256_hex(payload).map_err(db)?,
        key: idempotency,
    };
    let result = journal::dispatch(
        &mut repo,
        key,
        &canonicalize_jcs_string(payload).map_err(db)?,
        now,
    )
    .now_or_never()
    .ok_or_else(|| db("SQLite journal operation yielded"))??;
    if let Some(raw) = &result {
        let receipt: Value = serde_json::from_str(raw).map_err(db)?;
        let entry = receipt["entryId"]
            .as_str()
            .ok_or_else(|| db("missing journal receipt ID"))?;
        conn.execute(
            include_str!("../../../sql/queries/metadata/enqueue_effect.sql"),
            rusqlite::params![
                ctx.org_id.as_str(),
                ctx.correlation_id.as_str(),
                now,
                idempotency,
                key,
                entry,
                raw
            ],
        )
        .map_err(db)?;
    }
    Ok(result)
}

pub(crate) async fn commit_document(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    group: aifina_ledger::domain::journal::PostingGroup,
    key: &str,
    now: i64,
) -> Result<aifina_ledger::domain::journal::sealed::SealedGroup, ProblemDetails> {
    if conn.is_autocommit() {
        return Err(db("journal write requires an active receipt transaction"));
    }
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

#[cfg(test)]
mod analytics_smoke;
#[cfg(test)]
mod visibility_parity;
