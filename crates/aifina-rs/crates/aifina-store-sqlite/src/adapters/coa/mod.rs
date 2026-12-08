//! Transaction-bound SQLite 3.54+ STRICT adapters for Chart of Accounts and `BLAKE3` dimension sets.

mod account_versions;
mod dimension_sets;
mod profiles;

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ledger::adapters::coa::{CoaQuery, command_ability as ledger_command_ability};
use aifina_ledger::domain::coa::OffBalanceBridge;
use aifina_ledger::ports::coa::CoaRepository;
use aifina_ledger::ports::dimensions::DimensionSetRepository;
use futures_util::FutureExt;
use rusqlite::Connection;
use serde_json::Value;

use crate::standalone_db_opener::SqliteOpenError;

/// Installs the CoA guards on the current generated SQLite schema inside the caller's transaction.
pub fn apply_coa_dimensions_migration(conn: &Connection) -> Result<(), SqliteOpenError> {
    if conn.is_autocommit() {
        return Err(backend(
            "CoA schema installation requires an active write transaction",
        ));
    }
    conn.execute_batch(include_str!("../../../sql/coa_dimensions/guards.sql"))
        .map_err(backend)
}

/// Transaction-scoped SQLite repository implementing [`CoaRepository`],
/// [`TemporalRepository<AccountId, AccountVersion>`], and [`DimensionSetRepository`].
pub struct SqliteCoaRepository<'a> {
    pub(super) conn: &'a Connection,
}

impl<'a> SqliteCoaRepository<'a> {
    /// Wraps an active SQLite connection inside the caller's transaction.
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }
}

/// Authorization capability required by a CoA / dimensions command key.
#[must_use]
pub fn command_ability(key: &str) -> Option<&'static str> {
    ledger_command_ability(key)
}

/// Executes a CoA / dimensions command inside the caller's active `BEGIN IMMEDIATE` transaction.
pub fn dispatch(
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    if command_ability(key).is_none() {
        return Ok(None);
    }
    let payload_json = aifina_core::canonicalize_jcs_string(payload).map_err(invalid)?;
    let mut repo = SqliteCoaRepository::new(conn);
    aifina_ledger::adapters::coa::dispatch(&mut repo, ctx, key, &payload_json, now_ms)
        .now_or_never()
        .ok_or_else(|| invalid("SQLite CoA operation unexpectedly yielded"))?
}

/// Executes a typed CoA / dimensions semantic query inside the caller's read transaction.
pub fn query_coa(
    conn: &Connection,
    ctx: &TenantCtx,
    query: CoaQuery,
) -> Result<Value, ProblemDetails> {
    let mut repo = SqliteCoaRepository::new(conn);
    async {
        match query {
            CoaQuery::AccountAsOf {
                book_scope,
                code,
                slice,
            } => {
                let av = repo
                    .resolve_account_by_code(ctx, book_scope, &code, slice)
                    .await?;
                serde_json::to_value(av).map_err(invalid)
            }
            CoaQuery::TrialBalanceAccounts { book_scope, slice } => {
                let visible: Vec<_> = repo
                    .list_active_versions(ctx, book_scope, slice)
                    .await?
                    .into_iter()
                    .filter(OffBalanceBridge::is_visible_in_statutory_trial_balance)
                    .collect();
                serde_json::to_value(visible).map_err(invalid)
            }
            CoaQuery::DimensionSetById(id) => {
                let ds = repo.get_dimension_set(ctx, &id).await?;
                serde_json::to_value(ds).map_err(invalid)
            }
            CoaQuery::DimensionSetsByTarget {
                dim_type,
                target_ulid,
            } => {
                let ids = repo
                    .find_sets_by_target(ctx, dim_type, &target_ulid)
                    .await?;
                serde_json::to_value(ids).map_err(invalid)
            }
            CoaQuery::ProfileCurrent(profile_id) => {
                let prof = repo.find_profile(ctx, &profile_id).await?;
                serde_json::to_value(prof).map_err(invalid)
            }
        }
    }
    .now_or_never()
    .ok_or_else(|| invalid("SQLite CoA query unexpectedly yielded"))?
}

pub(super) fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(400)
}

pub(super) fn db_err(e: rusqlite::Error) -> ProblemDetails {
    let detail = e.to_string();
    if detail.contains("ERR_TEMPORAL_OVERLAP") {
        return ProblemDetails::from_code(
            "aifina.ledger.temporal_overlap",
            "Overlapping active fin_account_version interval",
        )
        .with_status(409);
    }
    if detail.contains("ERR_INVALID_OFF_BALANCE_BRIDGE") {
        return ProblemDetails::from_code(
            "aifina.ledger.invalid_off_balance_bridge",
            "ERR_INVALID_OFF_BALANCE_BRIDGE: only 000.OB may be off_balance_bridge",
        )
        .with_status(422);
    }
    if detail.contains("ERR_ACCOUNT_IDENTITY_MISMATCH") {
        return ProblemDetails::from_code(
            "aifina.ledger.account_identity_mismatch",
            "ERR_ACCOUNT_IDENTITY_MISMATCH: account version does not match fin_account (org_id, id, code)",
        )
        .with_status(422);
    }
    if detail.contains("ERR_TEMPORAL_UPDATE_FORBIDDEN") {
        return ProblemDetails::from_code(
            "aifina.ledger.version_conflict",
            "Account version has already been superseded or cannot be mutated",
        )
        .with_status(409);
    }
    if detail.contains("ERR_DIMENSION_SET_BIJECTION") {
        return ProblemDetails::from_code("aifina.ledger.dimension_set_corrupt", detail)
            .with_status(409);
    }
    ProblemDetails::from_code("aifina.ledger.storage_error", detail).with_status(500)
}

pub(super) fn backend(e: impl ToString) -> SqliteOpenError {
    SqliteOpenError::Backend(e.to_string())
}
