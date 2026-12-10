//! PostgreSQL 19: the Data Plane migrations apply on a fresh database (twice, to prove they are
//! idempotent), and the journal migration backfills `rpt_bucket_delta` under each organization's
//! own context instead of switching the write-admission guard off.

use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    PG19_SDK_BASELINE_TABLES_RLS_SQL, PgPool, apply_data_plane_p23_migrations,
    apply_journal_migration,
};
pub mod support;
use aifina_testkit::TestPg19;
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;
use support::metadata_database;

const ADMIN_PW: &str = "journal_backfill_admin";
const ORG_A: &str = "org_01J00000000000000000000A01";
const ORG_B: &str = "org_01J00000000000000000000B01";
const ORG_FENCED: &str = "org_01J00000000000000000000C01";

fn pg19() -> Result<&'static TestPg19, String> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    INSTANCE
        .get_or_init(|| TestPg19::start("jbackfill", "postgres", ADMIN_PW))
        .as_ref()
        .map_err(Clone::clone)
}

/// Creates an empty database with the cluster roles and applies every Data Plane migration.
async fn migrated_database(pg: &TestPg19, db: &str) -> Result<PgPool, String> {
    static INIT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = INIT_LOCK.lock().await;
    let root = PgPool::connect(&pg.dsn("postgres", "postgres", ADMIN_PW))
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE {db}")))
        .execute(&root)
        .await
        .map_err(|e| e.to_string())?;
    root.close().await;
    let su = PgPool::connect(&pg.dsn(db, "postgres", ADMIN_PW))
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(include_str!(
        "../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    for (label, ddl) in [
        ("8guc", PG19_8GUC_AND_PAIRED_RLS_DDL_SQL),
        ("baseline", PG19_SDK_BASELINE_TABLES_RLS_SQL),
        ("idempotency", DATA_PLANE_IDEMPOTENCY_DDL_SQL),
    ] {
        sqlx::raw_sql(AssertSqlSafe(ddl.to_owned()))
            .execute(&su)
            .await
            .map_err(|e| format!("{label}: {e}"))?;
    }
    apply_data_plane_p23_migrations(&su)
        .await
        .map_err(|e| format!("p23: {e}"))?;
    Ok(su)
}

async fn guard_rejects_a_write_without_org_context(su: &PgPool) -> Result<(), String> {
    // A statement-level trigger fires even when no row qualifies.
    let err = sqlx::raw_sql(
        "INSERT INTO public.rpt_bucket_delta SELECT * FROM public.rpt_bucket_delta WHERE false",
    )
    .execute(su)
    .await
    .err()
    .ok_or("the write-admission guard on rpt_bucket_delta is not installed")?;
    if err.to_string().contains("ERR_ORG_GUC_MISSING") {
        Ok(())
    } else {
        Err(format!("unexpected guard error: {err}"))
    }
}

#[tokio::test]
async fn fresh_database_migrates_twice_and_keeps_the_admission_guard() -> Result<(), String> {
    let su = migrated_database(pg19()?, "fresh_twice").await?;
    guard_rejects_a_write_without_org_context(&su).await?;
    let partial: Option<String> = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE indexname = 'fin_journal_line_party_contract_idx'",
    )
    .fetch_optional(&su)
    .await
    .map_err(|e| e.to_string())?;
    if !partial.is_some_and(|d| d.contains("WHERE (party_id IS NOT NULL)")) {
        return Err("settlement balances index must exist as a partial index".to_owned());
    }
    // Model an existing installation whose VAT register predates the quarter index.
    sqlx::query("DROP INDEX public.fin_vat_register_period_idx")
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    apply_data_plane_p23_migrations(&su)
        .await
        .map_err(|e| format!("second pass: {e}"))?;
    let vat_period: String = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public'
         AND tablename = 'fin_vat_register_entry' AND indexname = 'fin_vat_register_period_idx'",
    )
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        vat_period.contains("(org_id, vat_period, created_at_ms, id)"),
        "{vat_period}"
    );
    guard_rejects_a_write_without_org_context(&su).await
}

/// One sealed single-line entry per organization, written the way a pre-upgrade database holds
/// it: no `rpt_bucket_delta` row yet. The superuser seeds under `replica` to skip the FK and
/// ledger triggers; CHECK constraints still apply. The group carries its reconciliation bridge,
/// which marks it as already restored, so the upgrade goes straight to the backfill.
async fn seed_sealed_line_without_delta(su: &PgPool, org: &str) -> Result<(), String> {
    let n = &org[org.len() - 3..];
    let id = |prefix: &str| format!("{prefix}_01J{:0>20}{n}", "");
    let (pgr, ent, usr, lin, acv) = (id("pgr"), id("ent"), id("usr"), id("lin"), id("acv"));
    let sql = format!(
        "SET session_replication_role = replica;
         INSERT INTO public.fin_posting_group (id, org_id, created_at, entry_id, sequence, effective_date, payload, recon_bridge_code)
           VALUES ('{pgr}', '{org}', 1000, '{ent}', 1, '2026-01-15', '{{}}', 'IDENTICAL');
         INSERT INTO public.fin_journal_entry (id, org_id, created_at, seal_entry_id, book_code, occurred_on,
           posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency,
           posting_group_id, sequence)
           VALUES ('{ent}', '{org}', 1000, '{ent}', 'RSBU',
           '2026-01-15', '2026-01', 1000, 'x', 'MANUAL', false, '{usr}', 'RUB',
           '{pgr}', 1);
         INSERT INTO public.fin_journal_line (id, org_id, created_at, entry_id, book_code, line_no, side,
           account_version_id, amount_minor, currency, base_amount_minor, qty_micro, is_red_storno, is_sensitive_entry)
           VALUES ('{lin}', '{org}', 1000, '{ent}', 'RSBU', 1,
           'debit', '{acv}', 500, 'RUB', 500, 0, false, false);
         INSERT INTO public.fin_entry_seal (org_id, entry_id, sealed_at, sealed_by)
           VALUES ('{org}', '{ent}', 1000, '{usr}');
         SET session_replication_role = origin;"
    );
    sqlx::raw_sql(AssertSqlSafe(sql))
        .execute(su)
        .await
        .map_err(|e| format!("seed {org}: {e}"))?;
    Ok(())
}

async fn delta_orgs(su: &PgPool) -> Result<Vec<String>, String> {
    sqlx::query_scalar("SELECT org_id FROM public.rpt_bucket_delta ORDER BY org_id")
        .fetch_all(su)
        .await
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn backfill_runs_under_each_organizations_own_context() -> Result<(), String> {
    let su = migrated_database(pg19()?, "backfill_orgs").await?;
    for (org, epoch) in [(ORG_A, 1), (ORG_B, 7)] {
        let tenant = format!("ten_{}", &org[4..]);
        metadata_database::seed_pg_org_and_accounts(&su, &tenant, org, epoch, "ACTIVE", false)
            .await?;
        seed_sealed_line_without_delta(&su, org).await?;
    }
    apply_journal_migration(&su)
        .await
        .map_err(|e| format!("journal migration: {e}"))?;
    if delta_orgs(&su).await? != [ORG_A, ORG_B] {
        return Err("every organization must get its own delta rows".to_owned());
    }
    // Idempotent: a second pass finds nothing to backfill.
    apply_journal_migration(&su)
        .await
        .map_err(|e| format!("second pass: {e}"))?;
    if delta_orgs(&su).await?.len() != 2 {
        return Err("a second pass must not duplicate deltas".to_owned());
    }
    guard_rejects_a_write_without_org_context(&su).await
}

#[tokio::test]
async fn backfill_does_not_write_behind_a_fenced_organization() -> Result<(), String> {
    let su = migrated_database(pg19()?, "backfill_fenced").await?;
    let tenant = format!("ten_{}", &ORG_FENCED[4..]);
    metadata_database::seed_pg_org_and_accounts(
        &su,
        &tenant,
        ORG_FENCED,
        3,
        "MOVED_READ_ONLY",
        false,
    )
    .await?;
    seed_sealed_line_without_delta(&su, ORG_FENCED).await?;
    let err = apply_journal_migration(&su)
        .await
        .err()
        .ok_or("a fenced organization must stop the backfill")?;
    if !err.to_string().contains("AXIOMA_PLACEMENT_FENCED") {
        return Err(format!("unexpected error: {err}"));
    }
    if !delta_orgs(&su).await?.is_empty() {
        return Err("the failed migration must roll back".to_owned());
    }
    Ok(())
}
