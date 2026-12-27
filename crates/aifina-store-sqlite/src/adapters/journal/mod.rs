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
use aifina_core::{
    BusinessDate, ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ledger::{
    adapters::journal::{self, FullStornoDispatchPayload},
    application::red_storno_service::{
        FullStornoRecoveryStatus, StockCompensationCheck, full_storno_request_hash,
    },
};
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
    let result = if key == journal::RED_STORNO_ONCE {
        let envelope: FullStornoDispatchPayload =
            serde_json::from_value(payload.clone()).map_err(|e| {
                ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                    .with_status(422)
            })?;
        if envelope.request.idempotency_key.trim() != idempotency.trim() {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.intent_key_mismatch",
                "full storno request idempotencyKey must match dispatch idempotency key",
            )
            .with_status(422));
        }
        let source_org_id =
            storno::lookup_entry_org_id(conn, &envelope.request.source.entry_id, &ctx.org_id)?;
        let admission = storno::build_admission_context(
            conn,
            ctx,
            source_org_id,
            envelope.request.occurred_on,
            envelope.current_source_version.unwrap_or(1),
            envelope
                .stock_compensation
                .unwrap_or(StockCompensationCheck::NotApplicable),
        )?;
        let mut repo = Repository {
            conn,
            ctx,
            now,
            soft_override: false,
            request_hash: full_storno_request_hash(&envelope.request)?,
            key: idempotency.trim(),
        };
        let raw = journal::dispatch_full_storno_once(&mut repo, envelope.request, &admission, now)
            .now_or_never()
            .ok_or_else(|| db("SQLite journal operation yielded"))??;
        Some(raw)
    } else {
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
        .now_or_never()
        .ok_or_else(|| db("SQLite journal operation yielded"))??
    };
    if let Some(raw) = &result {
        let receipt: Value = serde_json::from_str(raw).map_err(db)?;
        let is_replayed = receipt
            .get("replayed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !is_replayed {
            let entry = receipt["entryId"]
                .as_str()
                .or_else(|| receipt["stornoEntryId"].as_str())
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
    }
    Ok(result)
}

/// Recover a committed single-shot full red storno by idempotency key on SQLite.
pub fn recover_full_storno_by_key(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    idempotency_key: &str,
    replacement_occurred_on: BusinessDate,
    stock_compensation: StockCompensationCheck,
) -> Result<FullStornoRecoveryStatus, ProblemDetails> {
    let key = idempotency_key.trim();
    let source_org_id = storno::lookup_storno_key_org_id(conn, key, &ctx.org_id)?;
    let admission = storno::build_admission_context(
        conn,
        ctx,
        source_org_id,
        replacement_occurred_on,
        1,
        stock_compensation,
    )?;
    let mut repo = Repository {
        conn,
        ctx,
        now: 0,
        soft_override: false,
        request_hash: String::new(),
        key,
    };
    journal::recover_full_storno_by_key(&mut repo, &ctx.org_id, key, &admission)
        .now_or_never()
        .ok_or_else(|| db("SQLite journal recovery yielded"))?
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
