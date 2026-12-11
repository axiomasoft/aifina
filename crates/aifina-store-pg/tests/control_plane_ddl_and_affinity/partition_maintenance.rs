use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repack_concurrently_verified_child_partition_only() -> Result<(), String> {
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(pg).await?;

    // Create partitioned table owned by aifina_owner with a verified child partition,
    // plus a plain table AND a legacy INHERITS child (non-partition!) to verify Major 11.
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS public.dp_partitioned_lines (
             id BIGINT NOT NULL,
             org_id TEXT COLLATE \"C\" NOT NULL,
             PRIMARY KEY (org_id, id)
         ) PARTITION BY RANGE (id);
         ALTER TABLE public.dp_partitioned_lines OWNER TO aifina_owner;
         CREATE TABLE IF NOT EXISTS public.dp_partitioned_lines_p1
             PARTITION OF public.dp_partitioned_lines FOR VALUES FROM (0) TO (10000);
         ALTER TABLE public.dp_partitioned_lines_p1 OWNER TO aifina_owner;
         CREATE TABLE IF NOT EXISTS public.dp_plain_table (
             id BIGINT PRIMARY KEY
         );
         ALTER TABLE public.dp_plain_table OWNER TO aifina_owner;
         CREATE TABLE IF NOT EXISTS public.dp_legacy_inherits_child () INHERITS (public.dp_plain_table);
         ALTER TABLE public.dp_legacy_inherits_child OWNER TO aifina_owner;",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    // Major 11: connect_direct_migrator MUST reject :6432, :6433, :5433, keyword port=6432, and wrong roles!
    for bad_dsn in [
        "postgres://aifina_migrator:aifina_migrator_dev@127.0.0.1:6432/aifina_pod_0001",
        "postgres://aifina_migrator:aifina_migrator_dev@127.0.0.1:6433/aifina_pod_0001",
        "postgres://aifina_migrator:aifina_migrator_dev@127.0.0.1:5433/aifina_pod_0001",
        "host=127.0.0.1 port=6432 user=aifina_migrator password=aifina_migrator_dev dbname=aifina_pod_0001",
        "postgres://aifina_runtime:aifina_runtime_dev@127.0.0.1:5432/aifina_pod_0001",
    ] {
        let res = Pg19PodMaintenanceCoordinator::connect_direct_migrator(bad_dsn, 2).await;
        assert!(
            matches!(res, Err(PgStoreError::MaintenanceRejected(_))),
            "connect_direct_migrator must reject `{bad_dsn}`"
        );
    }

    let mig_pool = Pg19PodMaintenanceCoordinator::connect_direct_migrator_on_port(
        &pg.dsn("aifina_migrator", "aifina_migrator_dev"),
        pg.port,
        2,
    )
    .await
    .map_err(|e| e.to_string())?;

    // Reject partitioned parent
    let parent_res = Pg19PodMaintenanceCoordinator::repack_child_partition_concurrently(
        &mig_pool,
        "public",
        "dp_partitioned_lines",
    )
    .await;
    assert!(matches!(
        parent_res,
        Err(PgStoreError::MaintenanceRejected(_))
    ));

    // Reject non-child standalone table
    let plain_res = Pg19PodMaintenanceCoordinator::repack_child_partition_concurrently(
        &mig_pool,
        "public",
        "dp_plain_table",
    )
    .await;
    assert!(matches!(
        plain_res,
        Err(PgStoreError::MaintenanceRejected(_))
    ));

    // Major 11: Reject legacy INHERITS child table (has pg_inherits parent, but relispartition = false!)
    let legacy_res = Pg19PodMaintenanceCoordinator::repack_child_partition_concurrently(
        &mig_pool,
        "public",
        "dp_legacy_inherits_child",
    )
    .await;
    assert!(
        matches!(legacy_res, Err(PgStoreError::MaintenanceRejected(_))),
        "REPACK (CONCURRENTLY) must reject legacy INHERITS child outside declarative partitioning"
    );

    // Succeed on verified declarative child partition over direct PG as aifina_migrator
    let outcome = Pg19PodMaintenanceCoordinator::repack_child_partition_concurrently(
        &mig_pool,
        "public",
        "dp_partitioned_lines_p1",
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(outcome.executed_as_role, "aifina_migrator");
    assert_eq!(outcome.parent_table_name, "dp_partitioned_lines");

    Ok(())
}
