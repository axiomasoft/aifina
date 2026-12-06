//! Blocking PG 19 Paired `FORCE RLS` Mutation Suite (`C01..C08` + `M01..M14`, `EXIT 13`).
//!
//! Exposed via BOTH `aifina-ci rls-mutations` and `aifina-ci rls-mutation-suite` with identical
//! flags (`--mutations=M01..M14`, `--expect-killed=14`, `--module=<csv>`) and exit codes (`0`
//! clean baseline + all requested mutants killed; `13` any survivor or baseline failure).

#[path = "rls_catalog_audit.rs"]
pub mod catalog_audit;
#[path = "rls_mutants_m01_m07.rs"]
pub mod mutants_m01_m07;
#[path = "rls_mutants_m01_m14.rs"]
pub mod mutants_m08_m14;

use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::str::FromStr;
use std::time::{Duration, Instant};

use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, DataPlanePoolFactory, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    PG19_SDK_BASELINE_TABLES_RLS_SQL, PoolFactoryConfig, PoolProfile,
    apply_control_plane_migrations, apply_data_plane_p23_migrations,
};
use serde::{Deserialize, Serialize};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool};

use crate::CiError;
pub use catalog_audit::{CatalogCheckResult, RlsSeedIds, run_catalog_audit_c01_c08};
pub use mutants_m01_m07::MutantOutcome;

/// All 14 canonical S05.04 §3 mutant IDs in exact order.
pub const ALL_MUTANT_IDS: [&str; 14] = [
    "M01", "M02", "M03", "M04", "M05", "M06", "M07", "M08", "M09", "M10", "M11", "M12", "M13",
    "M14",
];

/// Configuration for [`run_rls_mutation_suite`].
#[derive(Debug, Clone)]
pub struct RlsMutationSuiteConfig {
    /// Selected mutant IDs to execute (default: `M01..M14`).
    pub mutations: Vec<String>,
    /// Minimum required number of killed mutants (default: `14`).
    pub expect_killed: usize,
    /// Optional CSV module filter (logged in report; baseline catalog always verified).
    pub module_filter: Option<String>,
}

/// Structured execution report emitted by [`run_rls_mutation_suite`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RlsMutationSuiteReport {
    /// Static catalog invariant checks (`C01..C08`).
    pub catalog_checks: Vec<CatalogCheckResult>,
    /// Executed mutant outcomes (`M01..M14`).
    pub mutants: Vec<MutantOutcome>,
    /// Count of killed mutants.
    pub killed_count: usize,
    /// Count of surviving mutants.
    pub survived_count: usize,
    /// Total elapsed wall-clock milliseconds.
    pub elapsed_ms: u64,
}

/// Parses `--mutations=M01..M14` or CSV `--mutations=M01,M02,M13` into canonical mutant IDs.
pub fn parse_mutations_spec(raw: &str) -> Result<Vec<String>, CiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("M01..M14") {
        return Ok(ALL_MUTANT_IDS.iter().map(|s| (*s).to_owned()).collect());
    }
    if let Some((start_s, end_s)) = trimmed.split_once("..") {
        let start_idx = ALL_MUTANT_IDS
            .iter()
            .position(|&m| m.eq_ignore_ascii_case(start_s.trim()))
            .ok_or_else(|| CiError::InvalidArgs(format!("unknown mutant `{start_s}`")))?;
        let end_idx = ALL_MUTANT_IDS
            .iter()
            .position(|&m| m.eq_ignore_ascii_case(end_s.trim()))
            .ok_or_else(|| CiError::InvalidArgs(format!("unknown mutant `{end_s}`")))?;
        if start_idx > end_idx {
            return Err(CiError::InvalidArgs(format!(
                "invalid mutant range `{trimmed}`"
            )));
        }
        return Ok(ALL_MUTANT_IDS[start_idx..=end_idx]
            .iter()
            .map(|s| (*s).to_owned())
            .collect());
    }
    let mut out = Vec::new();
    for tok in trimmed.split(',') {
        let t = tok.trim().to_ascii_uppercase();
        if !ALL_MUTANT_IDS.contains(&t.as_str()) {
            return Err(CiError::InvalidArgs(format!("unknown mutant `{t}`")));
        }
        if !out.contains(&t) {
            out.push(t);
        }
    }
    if out.is_empty() {
        return Err(CiError::InvalidArgs(
            "empty --mutations list is forbidden".to_owned(),
        ));
    }
    Ok(out)
}

/// Evaluates a [`RlsMutationSuiteReport`] and enforces `0` baseline failures, `0` survivors,
/// and `killed_count >= expect_killed` (otherwise returns `CiError::RlsMutationSurvivor` -> `EXIT 13`).
pub fn enforce_rls_mutation_verdict(
    report: &RlsMutationSuiteReport,
    expect_killed: usize,
) -> Result<(), CiError> {
    let failed_catalog: Vec<String> = report
        .catalog_checks
        .iter()
        .filter(|c| !c.passed)
        .map(|c| format!("{}({})", c.id, c.detail))
        .collect();
    if !failed_catalog.is_empty() {
        return Err(CiError::RlsMutationSurvivor(format!(
            "baseline catalog invariants failed: {}",
            failed_catalog.join("; ")
        )));
    }
    let survivors: Vec<String> = report
        .mutants
        .iter()
        .filter(|m| !m.killed)
        .map(|m| format!("{}({})", m.id, m.detail))
        .collect();
    if !survivors.is_empty() {
        return Err(CiError::RlsMutationSurvivor(format!(
            "{} RLS mutant(s) SURVIVED: {}",
            survivors.len(),
            survivors.join("; ")
        )));
    }
    if report.killed_count < expect_killed {
        return Err(CiError::RlsMutationSurvivor(format!(
            "killed {} mutants, expected at least {expect_killed}",
            report.killed_count
        )));
    }
    Ok(())
}

/// Executes the live PG 19 Paired `FORCE RLS` static audit (`C01..C08`) and all selected
/// S05.04 §3 mutants (`M01..M14`) inside isolated savepoints.
pub fn run_rls_mutation_suite(
    repo_root: &Path,
    cfg: &RlsMutationSuiteConfig,
) -> Result<RlsMutationSuiteReport, CiError> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| CiError::Gate(format!("failed to build tokio runtime: {e}")))?;

    let report = rt.block_on(run_rls_mutation_suite_async(repo_root, cfg))?;
    enforce_rls_mutation_verdict(&report, cfg.expect_killed)?;
    Ok(report)
}

/// Runs the full `C01..C08` + `M01..M14` suite against an already-bootstrapped live PG 19 +
/// Yandex Odyssey stack (reusable directly from async integration tests!).
pub async fn run_rls_mutation_suite_on_live_db(
    su_pool: &PgPool,
    cp_pool: &PgPool,
    odyssey_runtime_dsn: &str,
    cfg: &RlsMutationSuiteConfig,
) -> Result<RlsMutationSuiteReport, CiError> {
    let start = Instant::now();
    let seed = RlsSeedIds::deterministic();

    seed_baseline_rows(su_pool, &seed)
        .await
        .map_err(CiError::RlsMutationSurvivor)?;

    let runtime_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: odyssey_runtime_dsn.to_owned(),
        profile: PoolProfile::HttpOltp,
        max_connections: 8,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| CiError::Gate(format!("runtime pool connect via Odyssey failed: {e}")))?;

    // Phase 1: Static catalog audit C01..C08 on the clean migrated baseline schema
    let catalog_checks = run_catalog_audit_c01_c08(su_pool, &runtime_pool, &seed)
        .await
        .map_err(CiError::RlsMutationSurvivor)?;

    // Phase 2: Provision future-phase fixtures & Control Plane rows with identical roles
    mutants_m08_m14::provision_future_phase_fixtures(su_pool, &seed)
        .await
        .map_err(CiError::RlsMutationSurvivor)?;

    // Phase 3: Execute every requested S05.04 §3 mutant in its own isolated savepoint / pool
    let mut mutants = Vec::with_capacity(cfg.mutations.len());
    for m_id in &cfg.mutations {
        let outcome = match m_id.as_str() {
            "M01" => mutants_m01_m07::run_m01(su_pool).await,
            "M02" => mutants_m01_m07::run_m02(su_pool, &seed).await,
            "M03" => mutants_m01_m07::run_m03(su_pool, &seed).await,
            "M04" => mutants_m01_m07::run_m04(&runtime_pool, &seed).await,
            "M05" => mutants_m01_m07::run_m05(&runtime_pool, &seed).await,
            "M06" => mutants_m01_m07::run_m06(odyssey_runtime_dsn, &seed).await,
            "M07" => mutants_m01_m07::run_m07(&runtime_pool, &seed).await,
            "M08" => mutants_m08_m14::run_m08(&runtime_pool, &seed).await,
            "M09" => mutants_m08_m14::run_m09(su_pool, &seed).await,
            "M10" => mutants_m08_m14::run_m10(&runtime_pool, &seed).await,
            "M11" => mutants_m08_m14::run_m11(su_pool, cp_pool, &runtime_pool, &seed).await,
            "M12" => mutants_m08_m14::run_m12(&runtime_pool, &seed).await,
            "M13" => mutants_m08_m14::run_m13(su_pool, &seed).await,
            "M14" => mutants_m08_m14::run_m14(&runtime_pool, &seed).await,
            other => Err(format!("unknown mutant `{other}`")),
        }
        .map_err(CiError::RlsMutationSurvivor)?;
        mutants.push(outcome);
    }

    runtime_pool.close().await;

    let killed_count = mutants.iter().filter(|m| m.killed).count();
    let survived_count = mutants.len().saturating_sub(killed_count);
    let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);

    Ok(RlsMutationSuiteReport {
        catalog_checks,
        mutants,
        killed_count,
        survived_count,
        elapsed_ms,
    })
}

async fn run_rls_mutation_suite_async(
    repo_root: &Path,
    cfg: &RlsMutationSuiteConfig,
) -> Result<RlsMutationSuiteReport, CiError> {
    let pg = IsolatedPg19WithOdyssey::start(
        "aifina_rls_ci",
        "aifina_rls_ci_su_pw",
        "aifina_rls_ci_rt_pw",
    )
    .map_err(CiError::Gate)?;
    let su_dsn = pg.direct_dsn("postgres", &pg.super_pw);
    let su_opts = PgConnectOptions::from_str(&su_dsn)
        .map_err(|e| CiError::Gate(format!("invalid superuser DSN: {e}")))?;
    let su_pool = PgPoolOptions::new()
        .max_connections(6)
        .connect_with(su_opts)
        .await
        .map_err(|e| CiError::Gate(format!("superuser connect failed: {e}")))?;

    bootstrap_isolated_pg19(repo_root, &su_pool)
        .await
        .map_err(CiError::Gate)?;

    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.direct_dsn("aifina_cp_runtime", "aifina_rls_ci_cp_pw"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 6,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| CiError::Gate(format!("cp pool connect failed: {e}")))?;

    let odyssey_dsn = pg.odyssey_runtime_dsn();
    let report = run_rls_mutation_suite_on_live_db(&su_pool, &cp_pool, &odyssey_dsn, cfg).await?;
    cp_pool.close().await;
    su_pool.close().await;
    Ok(report)
}

async fn bootstrap_isolated_pg19(repo_root: &Path, su_pool: &PgPool) -> Result<(), String> {
    let cluster_init_path = repo_root.join("infra/pg19/init/00_cluster_roles_and_extensions.sql");
    let cluster_init_sql = std::fs::read_to_string(&cluster_init_path)
        .map_err(|e| format!("failed to read `{}`: {e}", cluster_init_path.display()))?;

    sqlx::raw_sql(AssertSqlSafe(cluster_init_sql))
        .execute(su_pool)
        .await
        .map_err(|e| format!("00_cluster_roles_and_extensions.sql failed: {e}"))?;

    sqlx::raw_sql(
        "ALTER ROLE aifina_migrator   WITH PASSWORD 'aifina_rls_ci_mig_pw'; \
         ALTER ROLE aifina_runtime    WITH PASSWORD 'aifina_rls_ci_rt_pw'; \
         ALTER ROLE aifina_worker     WITH PASSWORD 'aifina_rls_ci_wrk_pw'; \
         ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_rls_ci_cp_pw'; \
         ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rls_ci_rep_pw';",
    )
    .execute(su_pool)
    .await
    .map_err(|e| format!("role password setup failed: {e}"))?;

    apply_control_plane_migrations(su_pool)
        .await
        .map_err(|e| format!("control-plane migrations failed: {e}"))?;

    // Apply migration 0002 + generated migration 0003 + P2.2 idempotency + P2.3 data-plane DDL
    // twice to prove idempotency and guarantee §6 RLS coverage on epoch, CDC, and lineage tables.
    for pass in 1..=2 {
        sqlx::raw_sql(AssertSqlSafe(PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned()))
            .execute(su_pool)
            .await
            .map_err(|e| format!("0002 migration pass {pass} failed: {e}"))?;
        sqlx::raw_sql(AssertSqlSafe(PG19_SDK_BASELINE_TABLES_RLS_SQL.to_owned()))
            .execute(su_pool)
            .await
            .map_err(|e| format!("0003 migration pass {pass} failed: {e}"))?;
        sqlx::raw_sql(AssertSqlSafe(DATA_PLANE_IDEMPOTENCY_DDL_SQL.to_owned()))
            .execute(su_pool)
            .await
            .map_err(|e| format!("p2.2 idempotency migration pass {pass} failed: {e}"))?;
        apply_data_plane_p23_migrations(su_pool)
            .await
            .map_err(|e| format!("p2.3 data-plane migration pass {pass} failed: {e}"))?;
    }

    Ok(())
}

async fn seed_baseline_rows(su_pool: &PgPool, seed: &RlsSeedIds) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO public.ref_currency \
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at) \
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000) \
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(su_pool)
    .await
    .map_err(|e| format!("seed ref_currency: {e}"))?;

    sqlx::query(
        "INSERT INTO public.core_organization \
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings) \
         VALUES \
         ($1, 1000, 'Org Alpha', 'RU', 'RUB', 'LEGAL_ENTITY', $3, 1, 'ACTIVE', '{}'), \
         ($2, 1000, 'Org Beta',  'RU', 'RUB', 'LEGAL_ENTITY', $3, 1, 'ACTIVE', '{}') \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(&seed.org_alpha)
    .bind(&seed.org_beta)
    .bind(&seed.tenant_id)
    .execute(su_pool)
    .await
    .map_err(|e| format!("seed core_organization: {e}"))?;

    // Seed P2.3 local epoch, runtime lineage, and sync sequence rows for both seeded orgs
    // (when P2.3 data-plane tables are installed) so write-admission triggers pass for clean orgs.
    let p23_installed: bool =
        sqlx::query_scalar("SELECT to_regclass('public.sys_org_local_epoch') IS NOT NULL")
            .fetch_one(su_pool)
            .await
            .map_err(|e| format!("check p23 tables: {e}"))?;
    if p23_installed {
        let mut tx = su_pool.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("seed p23 replica role: {e}"))?;
        for org_id in [&seed.org_alpha, &seed.org_beta] {
            sqlx::query(
                "INSERT INTO public.sys_org_local_epoch \
                 (org_id, active_epoch, write_fenced, cdc_capture_on, effect_admission_open, updated_at) \
                 VALUES ($1, 1, FALSE, FALSE, TRUE, 1000) ON CONFLICT (org_id) DO NOTHING",
            )
            .bind(org_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("seed sys_org_local_epoch: {e}"))?;
            let lin = format!("lin_rls_{org_id}");
            sqlx::query(
                "INSERT INTO public.sys_runtime_lineage \
                 (org_id, origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at) \
                 VALUES ($1, $2, $2, 1, 0, '0', FALSE, 'CLEAN', 1000) ON CONFLICT (org_id) DO NOTHING",
            )
            .bind(org_id)
            .bind(&lin)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("seed sys_runtime_lineage: {e}"))?;
            sqlx::query(
                "INSERT INTO public.sys_tenant_sync_seq (org_id, last_commit_seq) \
                 VALUES ($1, 0) ON CONFLICT (org_id) DO NOTHING",
            )
            .bind(org_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("seed sys_tenant_sync_seq: {e}"))?;
        }
        tx.commit()
            .await
            .map_err(|e| format!("seed p23 commit: {e}"))?;
    }

    let mut seed_tx = su_pool.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *seed_tx)
        .await
        .map_err(|e| format!("seed baseline replica role: {e}"))?;

    sqlx::query(
        "INSERT INTO public.ref_direction \
         (id, org_id, created_at, name, name_sort_key, is_active, hierarchy_path) \
         VALUES \
         ($1, $4, 1000, 'Dir Alpha 1', 'dir alpha 1', TRUE, '/1'), \
         ($2, $4, 1000, 'Dir Alpha 2', 'dir alpha 2', TRUE, '/2'), \
         ($3, $5, 1000, 'Dir Beta 1',  'dir beta 1',  TRUE, '/1') \
         ON CONFLICT DO NOTHING",
    )
    .bind(&seed.dir_alpha_1)
    .bind(&seed.dir_alpha_2)
    .bind(&seed.dir_beta_1)
    .bind(&seed.org_alpha)
    .bind(&seed.org_beta)
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| format!("seed ref_direction: {e}"))?;

    sqlx::query(
        "INSERT INTO public.ref_article \
         (id, org_id, created_at, name, name_sort_key, is_active, parent_path, is_sensitive, article_kind, nu_deductible_mode) \
         VALUES \
         ($1, $4, 1000, 'Alpha Plain',     'alpha plain',     TRUE, '/', FALSE, 'PNL_EXP', 'FULL'), \
         ($2, $4, 1000, 'Alpha Sensitive', 'alpha sensitive', TRUE, '/', TRUE,  'PNL_EXP', 'FULL'), \
         ($3, $5, 1000, 'Beta Plain',      'beta plain',      TRUE, '/', FALSE, 'PNL_EXP', 'FULL') \
         ON CONFLICT DO NOTHING",
    )
    .bind(&seed.art_alpha_plain)
    .bind(&seed.art_alpha_sens)
    .bind(&seed.art_beta_plain)
    .bind(&seed.org_alpha)
    .bind(&seed.org_beta)
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| format!("seed ref_article: {e}"))?;

    sqlx::query(
        "INSERT INTO public.doc_document \
         (id, org_id, created_at, doc_type, doc_date, economic_date, direction_id, status, currency, total_minor, total_tax_minor, origin, ext) \
         VALUES \
         ($1, $5, 1000, 'UPD', 1000, '2026-06-01', $7,   'POSTED', 'RUB', 10000, 2000, 'manual', '{}'), \
         ($2, $5, 1000, 'UPD', 1000, '2026-06-01', $8,   'POSTED', 'RUB', 20000, 4000, 'manual', '{}'), \
         ($3, $5, 1000, 'UPD', 1000, '2026-06-01', NULL, 'POSTED', 'RUB', 30000, 6000, 'manual', '{}'), \
         ($4, $6, 1000, 'UPD', 1000, '2026-06-01', $9,   'POSTED', 'RUB', 40000, 8000, 'manual', '{}') \
         ON CONFLICT DO NOTHING",
    )
    .bind(&seed.doc_alpha_dir1)
    .bind(&seed.doc_alpha_dir2)
    .bind(&seed.doc_alpha_nodir)
    .bind(&seed.doc_beta_dir1)
    .bind(&seed.org_alpha)
    .bind(&seed.org_beta)
    .bind(&seed.dir_alpha_1)
    .bind(&seed.dir_alpha_2)
    .bind(&seed.dir_beta_1)
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| format!("seed doc_document: {e}"))?;

    sqlx::query(
        "INSERT INTO public.authz_role \
         (id, org_id, created_at, version, key, kind, title, status) \
         VALUES \
         ($1, NULL, 1000, 1, 'builtin.owner', 'builtin', 'Owner', 'ACTIVE'), \
         ($2, $4,   1000, 1, 'custom.alpha',  'custom',  'Alpha', 'ACTIVE'), \
         ($3, $5,   1000, 1, 'custom.beta',   'custom',  'Beta',  'ACTIVE') \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(&seed.role_global)
    .bind(&seed.role_alpha)
    .bind(&seed.role_beta)
    .bind(&seed.org_alpha)
    .bind(&seed.org_beta)
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| format!("seed authz_role: {e}"))?;

    seed_tx
        .commit()
        .await
        .map_err(|e| format!("seed baseline commit: {e}"))?;

    Ok(())
}

/// Isolated PostgreSQL 19.0 + Yandex Odyssey 1.3+ transaction-pooling stack for CI & E2E tests.
pub struct IsolatedPg19WithOdyssey {
    network_name: Option<String>,
    pg_container: Option<String>,
    odyssey_container: Option<String>,
    odyssey_conf_path: Option<std::path::PathBuf>,
    host: String,
    pg_port: u16,
    odyssey_port: u16,
    db_name: String,
    /// Superuser password (`postgres`).
    pub super_pw: String,
    runtime_pw: String,
}

impl IsolatedPg19WithOdyssey {
    /// Direct PostgreSQL `:5432` DSN (superuser / migrator / control-plane).
    #[must_use]
    pub fn direct_dsn(&self, user: &str, pw: &str) -> String {
        format!(
            "postgres://{user}:{pw}@{}:{}/{}",
            self.host, self.pg_port, self.db_name
        )
    }

    /// Yandex Odyssey `:6432` transaction-pooled runtime DSN (`aifina_runtime`).
    #[must_use]
    pub fn odyssey_runtime_dsn(&self) -> String {
        format!(
            "postgres://aifina_runtime:{}@{}:{}/{}",
            self.runtime_pw, self.host, self.odyssey_port, self.db_name
        )
    }

    /// Starts an isolated PostgreSQL 19.0 container + Yandex Odyssey 1.3+ transaction pooler
    /// (`pool "transaction"`, `pool_size 1` for deterministic cross-client backend reuse in `M06`).
    pub fn start(db_name: &str, super_pw: &str, runtime_pw: &str) -> Result<Self, String> {
        if let (Ok(host), Ok(port_s), Ok(ody_port_s), Ok(db), Ok(pw), Ok(rt_pw)) = (
            std::env::var("AIFINA_RLS_PG19_HOST"),
            std::env::var("AIFINA_RLS_PG19_PORT"),
            std::env::var("AIFINA_RLS_ODYSSEY_PORT"),
            std::env::var("AIFINA_RLS_PG19_DB"),
            std::env::var("AIFINA_RLS_PG19_SUPER_PW"),
            std::env::var("AIFINA_RLS_RUNTIME_PW"),
        ) {
            let pg_port: u16 = port_s.parse().map_err(|e| format!("bad pg port: {e}"))?;
            let odyssey_port: u16 = ody_port_s
                .parse()
                .map_err(|e| format!("bad odyssey port: {e}"))?;
            return Ok(Self {
                network_name: None,
                pg_container: None,
                odyssey_container: None,
                odyssey_conf_path: None,
                host,
                pg_port,
                odyssey_port,
                db_name: db,
                super_pw: pw,
                runtime_pw: rt_pw,
            });
        }

        let l1 = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let pg_port = l1.local_addr().map_err(|e| e.to_string())?.port();
        drop(l1);

        let l2 = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let odyssey_port = l2.local_addr().map_err(|e| e.to_string())?.port();
        drop(l2);

        let pid = std::process::id();
        let net_name = format!("aifina-rls-net-{pid}-{pg_port}");
        let pg_cname = format!("aifina-rls-pg-{pid}-{pg_port}");
        let ody_cname = format!("aifina-rls-ody-{pid}-{odyssey_port}");

        let _ = Command::new("docker")
            .args(["rm", "-f", &ody_cname, &pg_cname])
            .output();
        let _ = Command::new("docker")
            .args(["network", "rm", &net_name])
            .output();

        let net_out = Command::new("docker")
            .args(["network", "create", &net_name])
            .output()
            .map_err(|e| format!("docker network create failed: {e}"))?;
        if !net_out.status.success() {
            return Err(format!(
                "docker network create failed: {}",
                String::from_utf8_lossy(&net_out.stderr)
            ));
        }

        let pg_out = Command::new("docker")
            .args([
                "run",
                "-d",
                "--rm",
                "--name",
                &pg_cname,
                "--network",
                &net_name,
                "--network-alias",
                "pg19-rls-primary",
                "-e",
                &format!("POSTGRES_PASSWORD={super_pw}"),
                "-e",
                &format!("POSTGRES_DB={db_name}"),
                "-p",
                &format!("127.0.0.1:{pg_port}:5432"),
                "postgres:19.0-trixie",
                "postgres",
                "-c",
                "password_encryption=scram-sha-256",
                "-c",
                "jit=off",
                "-c",
                "default_toast_compression=lz4",
                "-c",
                "timezone=UTC",
            ])
            .output()
            .map_err(|e| format!("failed to launch postgres:19.0-trixie: {e}"))?;
        if !pg_out.status.success() {
            let _ = Command::new("docker")
                .args(["network", "rm", &net_name])
                .output();
            return Err(format!(
                "docker run postgres:19.0-trixie failed: {}",
                String::from_utf8_lossy(&pg_out.stderr)
            ));
        }

        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let probe = Command::new("docker")
                .args([
                    "exec", &pg_cname, "psql", "-U", "postgres", "-d", db_name, "-c", "SELECT 1",
                ])
                .output();
            if matches!(probe, Ok(o) if o.status.success())
                && std::net::TcpStream::connect(("127.0.0.1", pg_port)).is_ok()
            {
                break;
            }
            if Instant::now() >= deadline {
                let _ = Command::new("docker")
                    .args(["rm", "-f", &pg_cname])
                    .output();
                let _ = Command::new("docker")
                    .args(["network", "rm", &net_name])
                    .output();
                return Err("timed out waiting for isolated PG 19 container".to_owned());
            }
            std::thread::sleep(Duration::from_millis(200));
        }

        // Render Yandex Odyssey transaction-pooling config (`pool_size 1` guarantees deterministic
        // backend reuse across independent client connections in M06).
        let ody_conf = format!(
            "daemonize no\n\
             pid_file \"/tmp/odyssey.pid\"\n\
             log_format \"%p %t %l [%i %s] (%c) %m\\n\"\n\
             log_to_stdout yes\n\
             log_syslog no\n\
             log_debug no\n\
             workers 2\n\
             resolvers 1\n\
             readahead 8192\n\
             cache_coroutine 10000\n\
             coroutine_stack_size 24\n\
             listen {{\n\
                 host \"*\"\n\
                 port 6432\n\
                 backlog 128\n\
             }}\n\
             storage \"pg19_rls_primary\" {{\n\
                 type \"remote\"\n\
                 host \"pg19-rls-primary\"\n\
                 port 5432\n\
             }}\n\
             database \"{db_name}\" {{\n\
                 user \"aifina_runtime\" {{\n\
                     authentication \"scram-sha-256\"\n\
                     password \"{runtime_pw}\"\n\
                     storage \"pg19_rls_primary\"\n\
                     storage_password \"{runtime_pw}\"\n\
                     pool \"transaction\"\n\
                     pool_size 1\n\
                     pool_timeout 5000\n\
                     pool_ttl 300\n\
                     maintain_params no\n\
                     pool_discard no\n\
                     pool_smart_discard no\n\
                     pool_cancel yes\n\
                     pool_rollback yes\n\
                     pool_reserve_prepared_statement yes\n\
                     client_fwd_error yes\n\
                 }}\n\
             }}\n"
        );
        let conf_path =
            std::env::temp_dir().join(format!("aifina-rls-ody-{pid}-{odyssey_port}.conf"));
        std::fs::write(&conf_path, ody_conf)
            .map_err(|e| format!("failed to write Odyssey config: {e}"))?;

        let ody_image = std::env::var("AIFINA_ODYSSEY_IMAGE")
            .unwrap_or_else(|_| "ghcr.io/yandex/odyssey:latest".to_owned());
        let mount_arg = format!("{}:/etc/odyssey/odyssey.conf:ro", conf_path.display());
        let ody_out = Command::new("docker")
            .args([
                "run",
                "-d",
                "--rm",
                "--name",
                &ody_cname,
                "--network",
                &net_name,
                "-p",
                &format!("127.0.0.1:{odyssey_port}:6432"),
                "-v",
                &mount_arg,
                "--entrypoint",
                "/app/odyssey",
                &ody_image,
                "/etc/odyssey/odyssey.conf",
            ])
            .output()
            .map_err(|e| format!("failed to launch Yandex Odyssey `{ody_image}`: {e}"))?;
        if !ody_out.status.success() {
            let _ = std::fs::remove_file(&conf_path);
            let _ = Command::new("docker")
                .args(["rm", "-f", &pg_cname])
                .output();
            let _ = Command::new("docker")
                .args(["network", "rm", &net_name])
                .output();
            return Err(format!(
                "docker run Odyssey `{ody_image}` failed: {}",
                String::from_utf8_lossy(&ody_out.stderr)
            ));
        }

        let ody_deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if std::net::TcpStream::connect(("127.0.0.1", odyssey_port)).is_ok() {
                break;
            }
            if Instant::now() >= ody_deadline {
                let logs = Command::new("docker")
                    .args(["logs", &ody_cname])
                    .output()
                    .map(|o| {
                        format!(
                            "{}{}",
                            String::from_utf8_lossy(&o.stdout),
                            String::from_utf8_lossy(&o.stderr)
                        )
                    })
                    .unwrap_or_default();
                let _ = Command::new("docker")
                    .args(["rm", "-f", &ody_cname, &pg_cname])
                    .output();
                let _ = Command::new("docker")
                    .args(["network", "rm", &net_name])
                    .output();
                let _ = std::fs::remove_file(&conf_path);
                return Err(format!(
                    "timed out waiting for Yandex Odyssey on 127.0.0.1:{odyssey_port}; logs: {logs}"
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        Ok(Self {
            network_name: Some(net_name),
            pg_container: Some(pg_cname),
            odyssey_container: Some(ody_cname),
            odyssey_conf_path: Some(conf_path),
            host: "127.0.0.1".to_owned(),
            pg_port,
            odyssey_port,
            db_name: db_name.to_owned(),
            super_pw: super_pw.to_owned(),
            runtime_pw: runtime_pw.to_owned(),
        })
    }
}

impl Drop for IsolatedPg19WithOdyssey {
    fn drop(&mut self) {
        if let Some(name) = &self.odyssey_container {
            let _ = Command::new("docker").args(["rm", "-f", name]).output();
        }
        if let Some(name) = &self.pg_container {
            let _ = Command::new("docker").args(["rm", "-f", name]).output();
        }
        if let Some(net) = &self.network_name {
            let _ = Command::new("docker").args(["network", "rm", net]).output();
        }
        if let Some(path) = &self.odyssey_conf_path {
            let _ = std::fs::remove_file(path);
        }
    }
}
