//! Transaction-bound SQLite 3.54+ STRICT adapters for Chart of Accounts and `BLAKE3` dimension sets.

mod account_versions;
mod dimension_sets;
mod profiles;

use std::collections::BTreeMap;

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ledger::adapters::coa::{CoaQuery, command_ability as ledger_command_ability};
use aifina_ledger::domain::coa::{BookScope, OffBalanceBridge};
use aifina_ledger::ports::coa::CoaRepository;
use aifina_ledger::ports::dimensions::DimensionSetRepository;
use futures_util::FutureExt;
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

use crate::standalone_db_opener::SqliteOpenError;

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

/// Applies the versioned CoA & Dimensions Data Plane migration inside the caller's `BEGIN IMMEDIATE` TX.
pub fn apply_coa_dimensions_migration(conn: &Connection) -> Result<(), SqliteOpenError> {
    apply_coa_dimensions_migration_with_book_map(conn, &BTreeMap::new())
}

/// Applies the CoA & Dimensions migration while transferring `fin_account.book_scope` from a
/// verified profile map. Any conflict aborts before switching uniqueness.
pub fn apply_coa_dimensions_migration_with_book_map(
    conn: &Connection,
    book_scope_by_code: &BTreeMap<String, BookScope>,
) -> Result<(), SqliteOpenError> {
    if conn.is_autocommit() {
        return Err(backend(
            "coa_dimensions migration requires an active BEGIN IMMEDIATE transaction",
        ));
    }

    // 1. Pre-flight conflict validation BEFORE modifying schema.
    if let Some(bad_id) = conn
        .query_row(
            include_str!("../../../sql/coa_dimensions/queries/check_orphan_version.sql"),
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(backend)?
    {
        return Err(backend(format!(
            "ERR_COA_MIGRATION_CONFLICT: fin_account_version {bad_id} does not match fin_account (org_id, id, code)"
        )));
    }
    if let Some(bad_id) = conn
        .query_row(
            include_str!("../../../sql/coa_dimensions/queries/check_bad_version_class.sql"),
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(backend)?
    {
        return Err(backend(format!(
            "ERR_COA_MIGRATION_CONFLICT: fin_account_version {bad_id} violates account_kind or 000.OB bridge rule"
        )));
    }

    // 2. Additive column upgrades for pre-P3.2 baseline databases.
    add_column_if_missing(
        conn,
        "fin_account",
        "book_scope",
        "ALTER TABLE fin_account ADD COLUMN book_scope TEXT NOT NULL COLLATE BINARY DEFAULT 'RSBU' CHECK (book_scope IN ('RSBU', 'MGMT', 'MGMT_ELIM', 'SHARED'));",
    )?;
    for (code, scope) in book_scope_by_code {
        conn.execute(
            include_str!("../../../sql/coa_dimensions/queries/update_account_book_scope.sql"),
            rusqlite::params![code, scope.as_str()],
        )
        .map_err(backend)?;
    }
    if let Some(dup) = conn
        .query_row(
            include_str!("../../../sql/coa_dimensions/queries/check_dup_account_scope.sql"),
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(backend)?
    {
        return Err(backend(format!(
            "ERR_COA_MIGRATION_CONFLICT: duplicate (org_id, book_scope, code) {dup}"
        )));
    }

    for (col_name, ddl) in [
        (
            "disallow_negative_balance",
            "ALTER TABLE fin_account_version ADD COLUMN disallow_negative_balance INTEGER NOT NULL DEFAULT 0 CHECK (disallow_negative_balance IN (0, 1));",
        ),
        (
            "is_tax_tracked_nu",
            "ALTER TABLE fin_account_version ADD COLUMN is_tax_tracked_nu INTEGER NOT NULL DEFAULT 0 CHECK (is_tax_tracked_nu IN (0, 1));",
        ),
        (
            "fx_reval_mode",
            "ALTER TABLE fin_account_version ADD COLUMN fx_reval_mode TEXT NOT NULL COLLATE BINARY DEFAULT 'none';",
        ),
        (
            "pbu18_category",
            "ALTER TABLE fin_account_version ADD COLUMN pbu18_category TEXT NOT NULL COLLATE BINARY DEFAULT 'excluded';",
        ),
        (
            "subkonto_schema",
            "ALTER TABLE fin_account_version ADD COLUMN subkonto_schema TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(subkonto_schema) = 1);",
        ),
        (
            "reporting_role",
            "ALTER TABLE fin_account_version ADD COLUMN reporting_role TEXT NOT NULL COLLATE BINARY DEFAULT 'none';",
        ),
    ] {
        add_column_if_missing(conn, "fin_account_version", col_name, ddl)?;
    }

    for (col_name, ddl) in [
        (
            "contract_id",
            "ALTER TABLE fin_journal_line ADD COLUMN contract_id TEXT COLLATE BINARY CHECK (contract_id IS NULL OR length(contract_id) BETWEEN 30 AND 31);",
        ),
        (
            "dimension_set_id",
            "ALTER TABLE fin_journal_line ADD COLUMN dimension_set_id TEXT COLLATE BINARY CHECK (dimension_set_id IS NULL OR length(dimension_set_id) BETWEEN 30 AND 31);",
        ),
        (
            "open_item_id",
            "ALTER TABLE fin_journal_line ADD COLUMN open_item_id TEXT COLLATE BINARY CHECK (open_item_id IS NULL OR length(open_item_id) BETWEEN 30 AND 31);",
        ),
    ] {
        add_column_if_missing(conn, "fin_journal_line", col_name, ddl)?;
    }

    // 3. Apply ordered migration parts 01_accounts -> 02_dimensions -> 03_guards.
    conn.execute_batch(include_str!("../../../sql/coa_dimensions/01_accounts.sql"))
        .map_err(backend)?;
    conn.execute_batch(include_str!(
        "../../../sql/coa_dimensions/02_dimensions.sql"
    ))
    .map_err(backend)?;
    conn.execute_batch(include_str!("../../../sql/coa_dimensions/03_guards.sql"))
        .map_err(backend)?;
    Ok(())
}

fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    column: &str,
    alter_sql: &str,
) -> Result<(), SqliteOpenError> {
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2);",
            rusqlite::params![table, column],
            |r| r.get(0),
        )
        .map_err(backend)?;
    if !exists {
        conn.execute_batch(alter_sql).map_err(backend)?;
    }
    Ok(())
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

fn backend(e: impl ToString) -> SqliteOpenError {
    SqliteOpenError::Backend(e.to_string())
}
