//! Populated journal upgrade and admission at the placement fence.
use super::*;
use aifina_store_pg as pg;
use aifina_testkit::journal_history;

async fn keys(pool: &PgPool) -> Check<Vec<String>> {
    let keys:Vec<String>=sqlx::query_scalar("SELECT c.conrelid::regclass::text||':'||pg_get_constraintdef(c.oid)
        FROM pg_constraint c JOIN pg_class t ON t.oid=c.conrelid
        WHERE c.contype='f' AND t.relnamespace='public'::regnamespace
        AND (t.relname LIKE 'fin_journal_%' OR t.relname IN ('rpt_bucket_delta','rpt_turnover_bucket'))
        ORDER BY 1").fetch_all(pool).await?;
    for side in ["debit", "credit"] {
        assert!(keys.contains(&format!("fin_journal_corr_pair:FOREIGN KEY (org_id, entry_id, {side}_line_no) REFERENCES fin_journal_line(org_id, entry_id, line_no)")),"{keys:?}");
    }
    Ok(keys)
}

pub(super) async fn upgrade(server: &TestPg19, clean: &PgPool) -> Check {
    sqlx::raw_sql("CREATE DATABASE journal_backfill")
        .execute(clean)
        .await?;
    let admin =
        PgPool::connect(&server.dsn("journal_backfill", "postgres", "metadata_admin")).await?;
    sqlx::raw_sql(include_str!(
        "../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&admin)
    .await?;
    let ddl = journal_history::predecessor_schema(true)?;
    for sql in [
        pg::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        &ddl,
        pg::DATA_PLANE_IDEMPOTENCY_DDL_SQL,
        pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
        pg::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
        pg::DATA_PLANE_P27_PARTNER_TX2_DDL_SQL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
            .execute(&admin)
            .await?;
    }
    pg::adapters::coa::apply_coa_dimensions_migration(&admin).await?;
    let owner = TenantCtx {
        org_id: OrgId::parse(LEGACY)?,
        ..ctx()
    };
    let seed = async |state: &str| {
        database::seed_pg_org_and_accounts(
            &admin,
            owner.tenant_id.as_str(),
            LEGACY,
            1,
            state,
            false,
        )
        .await
    };
    seed("ACTIVE").await?;
    let mut tx = begin_write_tx(&admin, &prologue(&owner)?).await?;
    sqlx::raw_sql(AssertSqlSafe(journal_history::history(false)))
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    // Match apply_dp_ddl: the SDK baseline installs the projection before
    // write-admission triggers are attached. Only its delta DDL is compatible
    // with the pre-journal header here (no posting_group_id yet).
    let delta = aifina_schema_gen::DualDbDdlCompiler::compile_pg19(
        &aifina_schema_gen::analytics_tables::bucket_delta(),
    )?;
    assert!(pg::PG19_SDK_BASELINE_TABLES_RLS_SQL.contains(&delta));
    sqlx::raw_sql(AssertSqlSafe(delta)).execute(&admin).await?;
    sqlx::raw_sql(pg::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL)
        .execute(&admin)
        .await?;
    seed("MOVED_READ_ONLY").await?;
    let err = pg::apply_journal_migration(&admin)
        .await
        .err()
        .ok_or("backfilled fenced history")?;
    assert!(err.to_string().contains("AXIOMA_PLACEMENT_FENCED"), "{err}");
    let (pool, _, _) = open_in(server, &[&owner], "journal_backfill").await?;
    let mut tx = begin_read_tx(&pool, &prologue(&owner)?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM rpt_bucket_delta WHERE org_id=$1")
            .bind(LEGACY)
            .fetch_one(tx.conn())
            .await?,
        0
    );
    let old: (String, i64) =
        sqlx::query_as("SELECT payload,sequence FROM fin_posting_group WHERE org_id=$1")
            .bind(LEGACY)
            .fetch_one(tx.conn())
            .await?;
    assert_eq!(old, ("{}".to_owned(), 37));
    assert!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM pg_attribute WHERE attrelid='fin_journal_entry'::regclass AND attname='posting_group_id')").fetch_one(tx.conn()).await?);
    let err = sqlx::query("SELECT axioma.assert_write_admission($1)")
        .bind(LEGACY)
        .execute(tx.conn())
        .await
        .err()
        .ok_or("admitted fenced write")?;
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("55000")
    );
    tx.rollback().await?;
    pool.close().await;
    seed("ACTIVE").await?;
    // Resolve the legacy journal columns before the current baseline builds
    // indexes on them. Keep the fixture's old filing evidence intact.
    pg::apply_journal_migration(&admin).await?;
    pg::apply_settlement_migration(&admin).await?;
    sqlx::raw_sql("ALTER TABLE tax_period_lock RENAME TO archived_filing_locks")
        .execute(&admin)
        .await?;
    sqlx::raw_sql(AssertSqlSafe(aifina_schema_gen::tax_tables::upgrade_sql(
        true, true,
    )?))
    .execute(&admin)
    .await?;
    let mut witness = None;
    for _ in 0..2 {
        database::apply_dp_ddl(&admin).await?;
        assert_eq!(keys(&admin).await?, keys(clean).await?);
        let (pool, _, reads) = open_in(server, &[&owner], "journal_backfill").await?;
        let mut tx = begin_read_tx(&pool, &prologue(&owner)?).await?;
        let hash = recovered(
            sqlx::query_as(HISTORY)
                .bind(LEGACY)
                .fetch_one(tx.conn())
                .await?,
            &sqlx::query_as::<_, Fact>(DIRECT)
                .bind(LEGACY)
                .fetch_all(tx.conn())
                .await?,
            &sqlx::query_as::<_, Fact>(DELTAS)
                .bind(LEGACY)
                .fetch_all(tx.conn())
                .await?,
        )?;
        if let Some(first) = witness.replace(hash.to_owned()) {
            assert_eq!(first, hash);
        }
        assert_eq!(counts(&mut tx, LEGACY).await?, (37, 2, 2, 0));
        tx.commit().await?;
        drop(reads);
        pool.close().await;
    }
    admin.close().await;
    Ok(())
}
