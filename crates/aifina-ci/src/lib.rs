//! Anti-Decay CI Suite for AiFina 2.0 (`L01..L17` + Country-Token Ban + Reuse First +
//! Thin UI Guards + `Canary Gate` (`EXIT 11`) + `Zero-Skip` (`EXIT 12`) + `T13` Pooler Lint +
//! JSON Schema Draft 2020-12 + RFC 8785 JCS 440 Vectors + Corpus/WriteSet/DAG Checks).

#![forbid(unsafe_code)]

pub mod canary_gate;
pub mod clean_core_gate;
pub mod corpus_and_writeset;
pub mod flaky_report;
pub mod h10_coverage_gate;
pub mod jcs_gate;
pub mod json_schema_gate;
pub mod pg19_odyssey;
pub mod pii_ledger_leak_gate;
pub mod pooler_tx_lint;
pub mod qualification_cli;
pub mod rules;
mod set_config_lint;
pub mod statutory_gate;
mod statutory_vector;
pub mod workspace_boundaries;
pub mod zero_skip;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Exit code emitted when the negative canary gate detects a silent rule or hit mismatch.
pub const EXIT_CANARY_SILENT_FAILURE: i32 = 11;

/// Exit code emitted when `zero-skip` detects skipped/ignored tests or zero executed tests.
pub const EXIT_ZERO_SKIP_VIOLATION: i32 = 12;

/// Exit code emitted when `flaky-report` finds a flaky or broken test across repeated runs.
pub const EXIT_FLAKY_TESTS: i32 = 13;

/// Exit code emitted when `H10` coverage or `src/` tree integrity check fails.
pub const EXIT_COVERAGE_GATE_FAILURE: i32 = 15;

/// Exit code emitted on invalid CLI arguments or missing/invalid card DAG metadata.
pub const EXIT_INVALID_CLI_OR_DAG: i32 = 2;

/// Canonical 17 anti-decay rule codes (`L01..L17`).
pub const ALL_CANONICAL_RULES: [&str; 17] = [
    "L01", "L02", "L03", "L04", "L05", "L06", "L07", "L08", "L09", "L10", "L11", "L12", "L13",
    "L14", "L15", "L16", "L17",
];

/// Single static-analysis violation emitted by `aifina-ci`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LintHit {
    /// 1-based source line number where the violation occurs.
    pub line: u32,
    /// Relative path from the scanned root (forward-slash normalized).
    pub relative_file: String,
    /// Rule code (`L01`..`L17` or `T13`).
    pub rule_code: String,
    /// Human-readable diagnostic message (excluded from canary bijection tuple).
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub message: String,
}

/// Canonical tuple recorded in `tools/ci_canary_fixtures/expected_canary_hits.json`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CanaryExpectedHit {
    /// 1-based line number (`±0` tolerance).
    pub line: u32,
    /// File path relative to `tools/ci_canary_fixtures/`.
    pub relative_file: String,
    /// Canonical rule code (`L01`..`L17` or `T13`).
    pub rule_code: String,
}

/// Canonical RFC 8785 JCS manifest for `expected_canary_hits.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanaryManifest {
    /// Sorted list of expected `(rule_code, relative_file, line)` hits.
    pub hits: Vec<CanaryExpectedHit>,
    /// Schema version (`1`).
    pub schema_version: u32,
}

/// Structured error returned by all fail-closed `aifina-ci` gates.
#[derive(Debug, Error)]
pub enum CiError {
    /// Filesystem I/O failure (fail-closed).
    #[error("I/O error at `{path}`: {source}")]
    Io {
        /// File or directory path involved.
        path: String,
        /// Underlying OS I/O error.
        #[source]
        source: std::io::Error,
    },

    /// Invalid UTF-8 file contents (fail-closed).
    #[error("non-UTF-8 file `{path}`: {detail}")]
    Utf8 {
        /// Path of the non-UTF-8 file.
        path: String,
        /// Error description.
        detail: String,
    },

    /// Rust AST parse error via `syn::parse_file` (fail-closed, zero regex fallback).
    #[error("Rust AST parse error in `{path}`: {detail}")]
    AstParse {
        /// Path of the Rust source file.
        path: String,
        /// `syn::Error` message.
        detail: String,
    },

    /// TOML manifest parse error (`Cargo.toml` / `deny.toml`).
    #[error("TOML parse error in `{path}`: {detail}")]
    TomlParse {
        /// Path of the TOML file.
        path: String,
        /// Parser detail.
        detail: String,
    },

    /// JSON parse or canonicalization failure.
    #[error("JSON error in `{path}`: {detail}")]
    Json {
        /// Path or context.
        path: String,
        /// Parser/canonicalizer detail.
        detail: String,
    },

    /// JSON Schema Draft 2020-12 compilation or validation failure.
    #[error("JSON Schema gate failed: {0}")]
    SchemaValidation(String),

    /// RFC 8785 JCS conformance gate failure.
    #[error("JCS gate failed: {0}")]
    Jcs(String),

    /// Canary gate failed (`EXIT 11`).
    #[error("CANARY_SILENT_FAILURE: {0}")]
    Canary(String),

    /// Zero-skip gate failed (`EXIT 12`).
    #[error("ZERO_SKIP_VIOLATION: {0}")]
    ZeroSkip(String),

    /// Repeated test runs disagree or a test never passes (`EXIT 13`).
    #[error("FLAKY_TESTS: {0}")]
    FlakyTests(String),

    /// H10 coverage or `src/` tree integrity gate failed (`EXIT 15`).
    #[error("H10_COVERAGE_GATE_FAILED: {0}")]
    CoverageGate(String),

    /// Invalid CLI arguments or card DAG failure (`EXIT 2`).
    #[error("invalid CLI or DAG configuration: {0}")]
    InvalidArgs(String),

    /// Statutory corpus verification failed.
    #[error("ERR_STATUTORY_CORPUS_TAMPERED: {0}")]
    Corpus(String),

    /// General CI gate violation (`EXIT 1`).
    #[error("CI gate failed: {0}")]
    Gate(String),
}

impl CiError {
    /// Returns the canonical process exit code for this error.
    #[must_use]
    pub const fn exit_code(&self) -> i32 {
        match self {
            Self::Corpus(_) => 42,
            Self::Canary(_) => EXIT_CANARY_SILENT_FAILURE,
            Self::ZeroSkip(_) => EXIT_ZERO_SKIP_VIOLATION,
            Self::FlakyTests(_) => EXIT_FLAKY_TESTS,
            Self::CoverageGate(_) => EXIT_COVERAGE_GATE_FAILURE,
            Self::InvalidArgs(_) => EXIT_INVALID_CLI_OR_DAG,
            _ => 1,
        }
    }
}

/// Normalizes a path relative to `base` using `/` separators.
pub fn relative_slash_path(base: &Path, path: &Path) -> Result<String, CiError> {
    let rel = path.strip_prefix(base).map_err(|_| {
        CiError::Gate(format!(
            "path `{}` is outside base `{}`",
            path.display(),
            base.display()
        ))
    })?;
    Ok(rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/"))
}

/// Discovers the monorepo root from `CARGO_MANIFEST_DIR`, `AIFINA_REPO_DIR`, or current dir.
pub fn discover_repo_root() -> Result<PathBuf, CiError> {
    let is_root = |p: &Path| p.join("Cargo.toml").is_file() && p.join("crates").is_dir();
    if let Ok(env_dir) = std::env::var("AIFINA_REPO_DIR")
        && !env_dir.trim().is_empty()
    {
        let p = PathBuf::from(env_dir);
        if is_root(&p) {
            return Ok(p);
        }
    }
    let cwd = std::env::current_dir().map_err(|e| CiError::Io {
        path: ".".to_owned(),
        source: e,
    })?;
    let mut cur = cwd.as_path();
    loop {
        if is_root(cur) {
            return Ok(cur.to_path_buf());
        }
        match cur.parent() {
            Some(parent) => cur = parent,
            None => break,
        }
    }
    let fallback = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    if is_root(&fallback) {
        return fallback.canonicalize().map_err(|e| CiError::Io {
            path: fallback.display().to_string(),
            source: e,
        });
    }
    Err(CiError::Gate(
        "unable to locate AiFina repository root containing Cargo.toml and crates/".to_owned(),
    ))
}

/// Reads a UTF-8 file fail-closed.
pub fn read_utf8_file(path: &Path) -> Result<String, CiError> {
    let bytes = std::fs::read(path).map_err(|e| CiError::Io {
        path: path.display().to_string(),
        source: e,
    })?;
    String::from_utf8(bytes).map_err(|e| CiError::Utf8 {
        path: path.display().to_string(),
        detail: e.to_string(),
    })
}

/// Sorts lint hits canonically by `(rule_code, relative_file, line, message)`.
pub fn sort_hits(hits: &mut [LintHit]) {
    hits.sort_by(|a, b| {
        a.rule_code
            .cmp(&b.rule_code)
            .then_with(|| a.relative_file.cmp(&b.relative_file))
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.message.cmp(&b.message))
    });
}

// CI binding to the same transaction-bound tax handlers used by the native bridge.
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_store_sqlite::{adapters::tax, standalone_db_opener::SqliteLifecycleHost};
use aifina_tax::adapters::storage::failure;

struct StatutorySqlite(SqliteLifecycleHost);
impl CommandBus for StatutorySqlite {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            let tx = self.0.begin_immediate_write().await.map_err(failure)?;
            let conn = tx.conn().map_err(failure)?;
            let key = &cmd.command_key;
            tax::authorize(ctx, tax::command_ability(key), true)?;
            let org = ctx.org_id.as_str();
            let digest = aifina_core::jcs_sha256_hex(&cmd.payload).map_err(failure)?;
            use rusqlite::{OptionalExtension, params};
            let previous = conn.query_row(
                "SELECT r.id, r.command_type, r.payload_sha256, r.result_json FROM cmd_receipt r JOIN core_organization o ON o.id=r.org_id WHERE r.org_id=?1 AND o.tenant_account_id=?2 AND r.idempotency_key=?3",
                params![org, ctx.tenant_id.as_str(), cmd.idempotency_key],
                |r| Ok((r.get::<_, String>("id")?,r.get::<_, String>("command_type")?, r.get::<_, String>("payload_sha256")?, r.get::<_, String>("result_json")?))
            ).optional().map_err(failure)?;
            let replayed = previous.is_some();
            let (id, raw) = if let Some((id, old_key, old_digest, raw)) = previous {
                if old_key != *key || digest != old_digest {
                    return Err(ProblemDetails::from_code(
                        "aifina.idempotency.payload_mismatch",
                        "statutory receipt differs",
                    )
                    .with_status(409));
                }
                (
                    aifina_core::CommandReceiptId::parse(&id).map_err(failure)?,
                    raw,
                )
            } else {
                let now = jiff::Timestamp::now().as_millisecond();
                let raw = tax::command(conn, ctx, key, &cmd.payload, &cmd.idempotency_key, now)?;
                let id = &ctx.correlation_id;
                conn.execute("INSERT INTO cmd_receipt(org_id,id,created_at,updated_at,command_type,idempotency_key,payload_sha256,status,status_code,result_json) VALUES(?1,?2,?3,?3,?4,?5,?6,'COMPLETED',200,?7)",
                    params![org,id.as_str(),now,key,cmd.idempotency_key,digest,raw]).map_err(failure)?;
                (id.clone(), raw)
            };
            let data = serde_json::from_str(&raw).map_err(failure)?;
            tx.commit().map_err(failure)?;
            tax::check_receipt(key, &raw)?;
            Ok(CommandReceipt {
                cmd_receipt_id: id,
                status_code: 200,
                data,
                idempotency_replayed: replayed,
            })
        })
    }
}
impl SemanticQuery for StatutorySqlite {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        req: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        let ctx = ctx.clone();
        Box::pin(async move {
            self.0
                .with_reader(move |conn| {
                    let snapshot = conn.unchecked_transaction().map_err(|e| {
                        aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(
                            e.to_string(),
                        )
                    })?;
                    Ok(tax::query(
                        &snapshot,
                        &ctx,
                        &req.view_key,
                        &req.filters,
                        jiff::Timestamp::now().as_millisecond(),
                    ))
                })
                .await
                .map_err(failure)?
        })
    }
}

/// Run the same golden examples in an isolated PG19 database through the API's production CQRS services.
pub async fn statutory_postgres(holding: statutory_gate::Holding) -> Result<usize, CiError> {
    use aifina_store_pg::{
        PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, PlacementFreezeState,
        PlacementRouter, PodRoute, PodTierKind, TenantPrologueCtx, TenantTx, TenantTxPrologue,
    };
    use aifina_tax::application::engine::UniversalTaxEngine;
    use sqlx::AssertSqlSafe;
    use statutory_gate::fail;
    use std::sync::Arc;
    const DB: &str = "statutory_holding";
    let server =
        aifina_testkit::TestPg19::start("statutory", DB, "statutory_fixture").map_err(fail)?;
    let admin = PgPool::connect(&server.dsn(DB, "postgres", "statutory_fixture"))
        .await
        .map_err(fail)?;
    for ddl in [
        include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        aifina_store_pg::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        aifina_store_pg::PG19_SDK_BASELINE_TABLES_RLS_SQL,
        aifina_store_pg::DATA_PLANE_IDEMPOTENCY_DDL_SQL,
        "ALTER ROLE aifina_runtime PASSWORD 'statutory_runtime'",
    ] {
        sqlx::raw_sql(ddl).execute(&admin).await.map_err(fail)?;
    }
    aifina_store_pg::apply_data_plane_p23_migrations(&admin)
        .await
        .map_err(fail)?;
    let pool = PgPool::connect(&server.dsn(DB, "aifina_runtime", "statutory_runtime"))
        .await
        .map_err(fail)?;
    let router = Arc::new(PlacementRouter::new_empty());
    router.register_pod_pools(DB, pool.clone(), pool.clone());
    for ctx in [&holding.ru, &holding.ae] {
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false).map_err(fail)?;
        let mut tx = TenantTx::begin(&admin, TenantTxPrologue::write(prologue))
            .await
            .map_err(fail)?;
        if ctx.org_id == holding.ru.org_id {
            sqlx::raw_sql(AssertSqlSafe(holding.catalog()?))
                .execute(tx.conn())
                .await
                .map_err(fail)?;
        }
        sqlx::raw_sql(AssertSqlSafe(holding.taxpayer(ctx, true)?))
            .execute(tx.conn())
            .await
            .map_err(fail)?;
        tx.commit().await.map_err(fail)?;
        router.seed_l1_route(PodRoute {
            org_id: ctx.org_id.to_string(),
            pod_id: DB.into(),
            db_name: DB.into(),
            tier_kind: PodTierKind::DedicatedDb,
            placement_epoch: 1,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: pool.clone(),
            ro_pool: pool.clone(),
        });
    }
    let bus = PgCommandBus::new(router.clone(), Arc::new(PerOrgTokenBucket::new()));
    let queries = PgSemanticQuery::new(router);
    holding
        .exercise(UniversalTaxEngine {
            commands: &bus,
            queries: &queries,
        })
        .await
}

/// Run a single holding on an ephemeral encrypted SQLite3MC store.
pub async fn statutory_sqlite(holding: statutory_gate::Holding) -> Result<usize, CiError> {
    use aifina_store_sqlite::{
        adapters, licensing,
        standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
    };
    use aifina_tax::application::engine::UniversalTaxEngine;
    use statutory_gate::fail;
    let dir = tempfile::tempdir().map_err(fail)?;
    let mut dek = zeroize::Zeroizing::new([0; 32]);
    getrandom::fill(dek.as_mut()).map_err(fail)?;
    let store = StatutorySqlite(
        SqliteLifecycleHost::open(
            dir.path().join("holding.db"),
            &dek,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            1,
        )
        .map_err(fail)?,
    );
    let tx = store.0.begin_immediate_write().await.map_err(fail)?;
    let conn = tx.conn().map_err(fail)?;
    adapters::apply_data_plane_migrations(conn).map_err(fail)?;
    licensing::apply_sqlite_licensing_migrations(conn).map_err(fail)?;
    conn.execute_batch(&holding.catalog()?).map_err(fail)?;
    for ctx in [&holding.ru, &holding.ae] {
        conn.execute_batch(&holding.taxpayer(ctx, false)?)
            .map_err(fail)?;
    }
    tx.commit().map_err(fail)?;
    holding
        .exercise(UniversalTaxEngine {
            commands: &store,
            queries: &store,
        })
        .await
}
