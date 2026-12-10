//! PostgreSQL 19 verification of non-superuser `aifina_migrator` metadata upgrade
//! and `TO axioma_app` scoping of sandbox RLS policies on `cst_record` / `cst_module_link`.

use aifina_core::{OrgId, TenantId};
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, MigrationEndpoint, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    PG19_SDK_BASELINE_TABLES_RLS_SQL, PgPool, TenantPrologueCtx, TenantTx, TenantTxPrologue,
    adapters::metadata::apply_metadata_migration, apply_data_plane_p23_migrations,
    export_consistent_snapshot_with_boundary, import_snapshot_scoped,
};
use aifina_testkit::TestPg19;
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;

pub mod support;
use support::metadata_database as database;

const ADMIN_PW: &str = "meta_mig_admin";
const MIG_PW: &str = "meta_mig_pw";
const RT_PW: &str = "meta_rt_pw";

fn pg19() -> Result<&'static TestPg19, String> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    INSTANCE
        .get_or_init(|| TestPg19::start("metamig", "postgres", ADMIN_PW))
        .as_ref()
        .map_err(Clone::clone)
}

async fn setup_db(pg: &TestPg19, db_name: &str) -> Result<PgPool, String> {
    static INIT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = INIT_LOCK.lock().await;
    let root = PgPool::connect(&pg.dsn("postgres", "postgres", ADMIN_PW))
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE {db_name}")))
        .execute(&root)
        .await
        .map_err(|e| e.to_string())?;
    root.close().await;

    let su = PgPool::connect(&pg.dsn(db_name, "postgres", ADMIN_PW))
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(include_str!(
        "../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(format!(
        "ALTER ROLE aifina_migrator WITH PASSWORD '{MIG_PW}'; \
         ALTER ROLE aifina_runtime WITH PASSWORD '{RT_PW}';"
    )))
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    Ok(su)
}

#[tokio::test]
async fn non_superuser_migrator_upgrades_legacy_doc_document_and_restores_force_rls()
-> Result<(), String> {
    let pg = pg19()?;
    let db = "legacy_mig_upgrade";
    let su = setup_db(pg, db).await?;

    sqlx::raw_sql(AssertSqlSafe(PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(PG19_SDK_BASELINE_TABLES_RLS_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(DATA_PLANE_IDEMPOTENCY_DDL_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    apply_data_plane_p23_migrations(&su)
        .await
        .map_err(|e| e.to_string())?;

    let ten = TenantId::generate();
    let org = OrgId::generate();
    database::seed_pg_org_and_accounts(&su, ten.as_str(), org.as_str(), 1, "ACTIVE", false).await?;

    // Reconstruct legacy pre-upgrade state: physical `doc_document` with FORCE RLS, no `doc_header` / `doc_number_sequence`
    sqlx::raw_sql(
        "DROP VIEW public.doc_document;
         DROP POLICY IF EXISTS doc_line_header_scope ON public.doc_line;
         DROP TRIGGER IF EXISTS guard_document_line ON public.doc_line;
         ALTER TABLE public.doc_line DROP CONSTRAINT IF EXISTS doc_line_header_fk;
         ALTER TABLE public.doc_line DROP CONSTRAINT IF EXISTS doc_line_org_id_document_id_fkey;
         DROP TABLE public.accum_generic_movement;
         DROP TABLE public.doc_header CASCADE;
         DROP TABLE public.doc_number_sequence;
         CREATE TABLE public.doc_document (
             id TEXT COLLATE \"C\" NOT NULL,
             org_id TEXT COLLATE \"C\" NOT NULL,
             created_at BIGINT NOT NULL,
             doc_type TEXT COLLATE \"C\" NOT NULL,
             doc_number TEXT COLLATE \"C\",
             doc_date BIGINT NOT NULL,
             economic_date TEXT COLLATE \"C\" NOT NULL,
             party_id TEXT COLLATE \"C\",
             contract_id TEXT COLLATE \"C\",
             direction_id TEXT COLLATE \"C\",
             status TEXT COLLATE \"C\" NOT NULL,
             currency TEXT COLLATE \"C\" NOT NULL,
             total_minor BIGINT NOT NULL,
             total_tax_minor BIGINT NOT NULL,
             tax_calculation_id TEXT COLLATE \"C\",
             origin TEXT COLLATE \"C\" NOT NULL,
             ext TEXT COLLATE \"C\" NOT NULL,
             posted_at BIGINT,
             posted_by TEXT COLLATE \"C\",
             PRIMARY KEY (org_id, id)
         );
         CALL axioma.install_paired_force_rls('public', 'doc_document', 'org_id', 'direction_id', NULL, false, false, false);",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let mut seed_tx = su.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *seed_tx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.doc_document
         (id, org_id, created_at, doc_type, doc_number, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext, posted_at, posted_by)
         VALUES
         ('doc_01J00000000000000000000071', $1, 1000, 'INVOICE', 'INV-2026-000007', 1000, '2026-03-01', 'POSTED', 'USD', 500, 0, 'ARCHIVE', '{}', 1005, 'usr_01J00000000000000000000001'),
         ('doc_01J00000000000000000000072', $1, 1001, 'INVOICE', NULL, 1001, '2026-03-02', 'DRAFT', 'USD', 100, 0, 'API', '{}', NULL, NULL)",
    )
    .bind(org.as_str())
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.doc_line
         (id, org_id, created_at, document_id, line_no, qty_scaled11, price_minor, amount_minor, tax_amount_minor, ext)
         VALUES ('dln_01J00000000000000000000071', $1, 1000, 'doc_01J00000000000000000000071', 1, 100000000000, 500, 500, 0, '{}')",
    )
    .bind(org.as_str())
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    seed_tx.commit().await.map_err(|e| e.to_string())?;

    // Connect as the normative non-superuser, NOBYPASSRLS `aifina_migrator` role and run upgrade + idempotent replay
    let mig = PgPool::connect(&pg.dsn(db, "aifina_migrator", MIG_PW))
        .await
        .map_err(|e| e.to_string())?;
    let (is_super, bypass_rls): (bool, bool) =
        sqlx::query_as("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user")
            .fetch_one(&mig)
            .await
            .map_err(|e| e.to_string())?;
    assert!(
        !is_super && !bypass_rls,
        "aifina_migrator must be NOSUPERUSER NOBYPASSRLS"
    );

    apply_metadata_migration(&mig)
        .await
        .map_err(|e| format!("non-superuser aifina_migrator upgrade failed: {e}"))?;
    apply_metadata_migration(&mig)
        .await
        .map_err(|e| format!("idempotent second call failed: {e}"))?;

    let header_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.doc_header WHERE org_id = $1")
            .bind(org.as_str())
            .fetch_one(&su)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(header_count, 2);

    let watermark: i64 = sqlx::query_scalar(
        "SELECT last_number FROM public.doc_number_sequence WHERE org_id = $1 AND doc_type = 'INVOICE' AND fiscal_year = 2026",
    )
    .bind(org.as_str())
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(watermark, 7);

    let view_kind: String = sqlx::query_scalar(
        "SELECT relkind::text FROM pg_class WHERE oid = to_regclass('public.doc_document')",
    )
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(view_kind, "v");

    for tbl in [
        "doc_header",
        "doc_line",
        "doc_number_sequence",
        "cst_record",
        "cst_module_link",
    ] {
        let forced: bool = sqlx::query_scalar(
            "SELECT relrowsecurity AND relforcerowsecurity FROM pg_class WHERE oid = to_regclass($1)",
        )
        .bind(format!("public.{tbl}"))
        .fetch_one(&su)
        .await
        .map_err(|e| e.to_string())?;
        assert!(
            forced,
            "table {tbl} must have ENABLE + FORCE ROW LEVEL SECURITY after upgrade"
        );
    }

    mig.close().await;
    su.close().await;
    Ok(())
}

#[tokio::test]
async fn sandbox_custom_records_and_links_migrate_under_migrator_while_isolated_for_app()
-> Result<(), String> {
    let pg = pg19()?;
    let su_src = setup_db(pg, "sandbox_mig_src").await?;
    let su_dst = setup_db(pg, "sandbox_mig_dst").await?;
    database::apply_dp_ddl(&su_src).await?;
    database::apply_dp_ddl(&su_dst).await?;

    let ten = TenantId::generate();
    let org = OrgId::generate();
    database::seed_pg_org_and_accounts(&su_src, ten.as_str(), org.as_str(), 1, "ACTIVE", false)
        .await?;
    database::seed_pg_org_and_accounts(
        &su_dst,
        ten.as_str(),
        org.as_str(),
        1,
        "DRAINING_FREEZE",
        true,
    )
    .await?;

    let mut tx = su_src.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.cst_record (org_id, id, is_sandbox, entity_key, data_json, created_at, updated_at) VALUES
         ($1, 'cst_01J00000000000000000000001', FALSE, 'custom.note', '{\"env\":\"prod\"}', 1000, 1000),
         ($1, 'cst_01J00000000000000000000002', TRUE,  'custom.note', '{\"env\":\"sandbox\"}', 1001, 1001)",
    )
    .bind(org.as_str())
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.cst_module_link (org_id, id, is_sandbox, source_entity, source_id, link_name, target_entity, target_id, ext_json, created_at) VALUES
         ($1, 'lnk_01J00000000000000000000001', FALSE, 'custom.note', 'cst_01J00000000000000000000001', 'ref_prod', 'party_party', 'pty_01J00000000000000000000001', '{}', 1000),
         ($1, 'lnk_01J00000000000000000000002', TRUE,  'custom.note', 'cst_01J00000000000000000000002', 'ref_sbx',  'party_party', 'pty_01J00000000000000000000001', '{}', 1001)",
    )
    .bind(org.as_str())
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;

    // Verify `axioma_app` (`aifina_runtime`) remains strictly sandbox-isolated in both modes
    let rt_src = PgPool::connect(&pg.dsn("sandbox_mig_src", "aifina_runtime", RT_PW))
        .await
        .map_err(|e| e.to_string())?;
    for sandbox in [false, true] {
        let mut rtx = TenantTx::begin(
            &rt_src,
            TenantTxPrologue::read(TenantPrologueCtx {
                tenant_id: ten.to_string(),
                org_id: org.to_string(),
                actor_id: "usr_01J00000000000000000000001".to_owned(),
                active_persona: "owner".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
                sandbox,
                placement_epoch: 1,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        let recs: Vec<(bool,)> = sqlx::query_as("SELECT is_sandbox FROM public.cst_record")
            .fetch_all(rtx.conn())
            .await
            .map_err(|e| e.to_string())?;
        let lnks: Vec<(bool,)> = sqlx::query_as("SELECT is_sandbox FROM public.cst_module_link")
            .fetch_all(rtx.conn())
            .await
            .map_err(|e| e.to_string())?;
        rtx.commit().await.map_err(|e| e.to_string())?;
        assert_eq!(
            recs,
            vec![(sandbox,)],
            "axioma_app must only see sandbox={sandbox} records"
        );
        assert_eq!(
            lnks,
            vec![(sandbox,)],
            "axioma_app must only see sandbox={sandbox} links"
        );
    }

    // Verify `aifina_migrator` exports AND imports BOTH prod and sandbox rows cleanly!
    let mig_src = PgPool::connect(&pg.dsn("sandbox_mig_src", "aifina_migrator", MIG_PW))
        .await
        .map_err(|e| e.to_string())?;
    let mig_dst = PgPool::connect(&pg.dsn("sandbox_mig_dst", "aifina_migrator", MIG_PW))
        .await
        .map_err(|e| e.to_string())?;
    let ep_src = MigrationEndpoint::Pg {
        migrator_pool: mig_src.clone(),
    };
    let ep_dst = MigrationEndpoint::Pg {
        migrator_pool: mig_dst.clone(),
    };

    let snap = export_consistent_snapshot_with_boundary(&ep_src, ten.as_str(), org.as_str(), 1)
        .await
        .map_err(|e| format!("export_snapshot_pg failed: {e}"))?;
    assert_eq!(
        snap.tables.get("cst_record").map(Vec::len),
        Some(2),
        "export_snapshot_pg must include both prod and sandbox cst_record rows"
    );
    assert_eq!(
        snap.tables.get("cst_module_link").map(Vec::len),
        Some(2),
        "export_snapshot_pg must include both prod and sandbox cst_module_link rows"
    );

    import_snapshot_scoped(&ep_dst, "job_01J00000000000000000000001", &snap, 2000)
        .await
        .map_err(|e| format!("import_snapshot_pg failed on sandbox rows: {e}"))?;

    let dst_recs: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.cst_record WHERE org_id = $1")
            .bind(org.as_str())
            .fetch_one(&su_dst)
            .await
            .map_err(|e| e.to_string())?;
    let dst_lnks: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.cst_module_link WHERE org_id = $1")
            .bind(org.as_str())
            .fetch_one(&su_dst)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!((dst_recs, dst_lnks), (2, 2));

    rt_src.close().await;
    mig_src.close().await;
    mig_dst.close().await;
    su_src.close().await;
    su_dst.close().await;
    Ok(())
}
