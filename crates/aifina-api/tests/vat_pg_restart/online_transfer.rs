use super::{HISTORY_DB, TestRes, fixtures};
use aifina_core::TenantCtx;
use aifina_store_pg::{
    MigrationEndpoint, PgPool, enable_cdc_capture_drained, export_consistent_snapshot_with_boundary,
};
use aifina_testkit::TestPg19;

pub(super) async fn capture(
    pg: &TestPg19,
    admin: &PgPool,
    owner: &TenantCtx,
) -> TestRes<MigrationEndpoint> {
    sqlx::query("ALTER ROLE aifina_migrator PASSWORD 'metadata_migrator'")
        .execute(admin)
        .await?;
    let pool = PgPool::connect(&pg.dsn(HISTORY_DB, "aifina_migrator", "metadata_migrator")).await?;
    let endpoint = MigrationEndpoint::Pg {
        migrator_pool: pool,
    };
    enable_cdc_capture_drained(
        &endpoint,
        owner.tenant_id.as_str(),
        owner.org_id.as_str(),
        1,
        1000,
    )
    .await?;
    Ok(endpoint)
}

pub(super) async fn verify(
    endpoint: &MigrationEndpoint,
    admin: &PgPool,
    owner: &TenantCtx,
) -> TestRes {
    let org = owner.org_id.as_str();
    let snap = export_consistent_snapshot_with_boundary(endpoint, owner.tenant_id.as_str(), org, 1)
        .await?;
    for table in fixtures::RU_VAT_TABLES {
        let rows = &snap.tables[table];
        assert!(
            !rows.is_empty() && rows.iter().all(|r| r["org_id"] == org),
            "{table}"
        );
        let first = sqlx::query_scalar::<_, i64>(
            "SELECT cdc_seq FROM sys_migration_cdc_log
            WHERE org_id=$1 AND table_name=$2 ORDER BY cdc_seq LIMIT 1",
        )
        .bind(org)
        .bind(table)
        .fetch_one(admin)
        .await?;
        assert!(
            snap.covered_cdc_seqs.contains(&first),
            "missing CDC boundary for {table}"
        );
    }
    Ok(())
}
