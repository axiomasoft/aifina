//! Transaction-bound PostgreSQL 19 adapters for Chart of Accounts and `BLAKE3` dimension sets.

mod account_versions;
mod dimension_sets;
mod profiles;

use std::collections::BTreeMap;

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ledger::adapters::coa::{CoaQuery, command_ability as ledger_command_ability};
use aifina_ledger::domain::coa::{
    BookScope, CoaProfile, MGMT_BASELINE_PROFILE_JCS, OffBalanceBridge,
};
use aifina_ledger::ports::coa::CoaRepository;
use aifina_ledger::ports::dimensions::DimensionSetRepository;
use serde_json::Value;
use sqlx::{AssertSqlSafe, PgPool};

use crate::PgStoreError;

/// Transaction-scoped PG 19 repository implementing [`CoaRepository`],
/// [`TemporalRepository<AccountId, AccountVersion>`], and [`DimensionSetRepository`].
pub struct PgCoaRepository<'a> {
    pub(super) conn: &'a mut sqlx::PgConnection,
}

impl<'a> PgCoaRepository<'a> {
    /// Wraps an already-authorized tenant transaction connection.
    pub fn new(conn: &'a mut sqlx::PgConnection) -> Self {
        Self { conn }
    }
}

/// Applies the versioned CoA & Dimensions Data Plane migration (`01_accounts` -> `02_dimensions`
/// -> `03_guards` + CDC trigger refresh) atomically in one transaction, transferring legacy
/// `fin_account.book_scope` assignments from verified baseline & installed CoA profiles.
pub async fn apply_coa_dimensions_migration(pool: &PgPool) -> Result<(), PgStoreError> {
    apply_coa_dimensions_migration_inner(pool, None).await
}

/// Applies the CoA & Dimensions Data Plane migration while transferring existing `fin_account`
/// rows into verified `book_scope` assignments from a validated profile map. Any conflict aborts
/// the transaction before switching uniqueness.
pub async fn apply_coa_dimensions_migration_with_book_map(
    pool: &PgPool,
    book_scope_by_code: &BTreeMap<String, BookScope>,
) -> Result<(), PgStoreError> {
    apply_coa_dimensions_migration_inner(pool, Some(book_scope_by_code)).await
}

async fn load_default_book_scope_map(
    conn: &mut sqlx::PgConnection,
) -> Result<BTreeMap<String, BookScope>, PgStoreError> {
    let mut profiles: Vec<String> = vec![MGMT_BASELINE_PROFILE_JCS.to_owned()];
    let has_templates: bool =
        sqlx::query_scalar("SELECT to_regclass('public.regc_coa_template') IS NOT NULL")
            .fetch_one(&mut *conn)
            .await
            .map_err(backend)?;
    if has_templates {
        let payloads: Vec<String> =
            sqlx::query_scalar("SELECT payload FROM public.regc_coa_template ORDER BY id ASC")
                .fetch_all(&mut *conn)
                .await
                .map_err(backend)?;
        for payload in payloads {
            if CoaProfile::parse_strict_jcs(&payload).is_ok() {
                profiles.push(payload);
            }
        }
    }
    let refs: Vec<&str> = profiles.iter().map(String::as_str).collect();
    CoaProfile::verified_book_scope_map(&refs).map_err(|e| PgStoreError::Backend(e.detail))
}

async fn apply_coa_dimensions_migration_inner(
    pool: &PgPool,
    explicit_book_map: Option<&BTreeMap<String, BookScope>>,
) -> Result<(), PgStoreError> {
    let mut tx = pool.begin().await.map_err(backend)?;
    sqlx::raw_sql(include_str!(
        "../../../sql/coa_dimensions/queries/lock_migration.sql"
    ))
    .execute(&mut *tx)
    .await
    .map_err(backend)?;

    let legacy_upgrade: bool = sqlx::query_scalar(include_str!(
        "../../../sql/coa_dimensions/queries/check_legacy_upgrade.sql"
    ))
    .fetch_one(&mut *tx)
    .await
    .map_err(backend)?;

    let effective_map = if legacy_upgrade {
        match explicit_book_map {
            Some(map) => map.clone(),
            None => load_default_book_scope_map(&mut tx).await?,
        }
    } else {
        BTreeMap::new()
    };

    sqlx::raw_sql(include_str!("../../../sql/coa_dimensions/01_accounts.sql"))
        .execute(&mut *tx)
        .await
        .map_err(backend)?;

    if legacy_upgrade && !effective_map.is_empty() {
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
        for (code, scope) in &effective_map {
            sqlx::query(include_str!(
                "../../../sql/coa_dimensions/queries/update_account_book_scope.sql"
            ))
            .bind(code)
            .bind(scope.as_str())
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
        }
        sqlx::query("SET LOCAL session_replication_role = origin")
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
    }

    sqlx::raw_sql(include_str!(
        "../../../sql/coa_dimensions/02_dimensions.sql"
    ))
    .execute(&mut *tx)
    .await
    .map_err(backend)?;

    sqlx::raw_sql(include_str!("../../../sql/coa_dimensions/03_guards.sql"))
        .execute(&mut *tx)
        .await
        .map_err(backend)?;

    sqlx::raw_sql(AssertSqlSafe(
        crate::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL.to_owned(),
    ))
    .execute(&mut *tx)
    .await
    .map_err(backend)?;

    tx.commit().await.map_err(backend)?;
    Ok(())
}

/// Authorization capability required by a CoA / dimensions command key.
#[must_use]
pub fn command_ability(key: &str) -> Option<&'static str> {
    ledger_command_ability(key)
}

/// Executes a CoA / dimensions command inside the caller's admitted TX2 connection.
/// Returns `Ok(Some(canonical_result_jcs))` if handled or `Ok(None)` if not a CoA command.
pub async fn dispatch(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    if command_ability(key).is_none() {
        return Ok(None);
    }
    let payload_json = aifina_core::canonicalize_jcs_string(payload).map_err(invalid)?;
    let mut repo = PgCoaRepository::new(conn);
    aifina_ledger::adapters::coa::dispatch(&mut repo, ctx, key, &payload_json, now_ms).await
}

/// Executes a typed CoA / dimensions semantic query inside the caller's read transaction.
pub async fn query_coa(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    query: CoaQuery,
) -> Result<Value, ProblemDetails> {
    let mut repo = PgCoaRepository::new(conn);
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

pub(super) fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(400)
}

pub(super) fn db_err(e: sqlx::Error) -> ProblemDetails {
    let detail = e.to_string();
    if detail.contains("ERR_TEMPORAL_OVERLAP")
        || detail.contains("excl_fin_account_version_active_slice")
    {
        return ProblemDetails::from_code(
            "aifina.ledger.temporal_overlap",
            "Overlapping active fin_account_version interval",
        )
        .with_status(409);
    }
    if detail.contains("chk_fin_account_version_bridge_000ob") {
        return ProblemDetails::from_code(
            "aifina.ledger.invalid_off_balance_bridge",
            "ERR_INVALID_OFF_BALANCE_BRIDGE: only 000.OB may be off_balance_bridge",
        )
        .with_status(422);
    }
    if detail.contains("fk_fin_account_version_account_code") {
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

fn backend(e: sqlx::Error) -> PgStoreError {
    PgStoreError::Backend(e.to_string())
}
