use super::*;

pub(super) async fn verify_pool_after_cancellation(
    pg: &ControlPlaneDb,
    su: &PgPool,
) -> Result<(), String> {
    // 1. sqlx #4423 cancel-safety probe with max_connections = 1
    let cancel_app_name = "sqlx_4423_cancel_test";
    let pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: format!(
            "{}?application_name={cancel_app_name}",
            pg.dsn("aifina_runtime", "aifina_runtime_dev")
        ),
        profile: PoolProfile::HttpOltp,
        max_connections: 1,
        acquire_timeout_ms: 3_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    // Major 7: Deterministic mid-flight cancellation DURING `pool.begin_with(...)`!
    // Pre-warm the single pooled connection and capture its backend PID.
    let prewarm_pid: i32 = sqlx::raw_sql("SELECT pg_backend_pid()")
        .fetch_one(&pool)
        .await
        .map_err(|e| e.to_string())?
        .get(0);

    let pool_for_cancel = pool.clone();
    let cancel_handle = tokio::spawn(async move {
        // begin_with executes BEGIN followed by pg_sleep(0.5) inside the begin_with future
        // so we can observe it live in pg_stat_activity and abort STRICTLY mid-begin_with,
        // leaving an uncommitted open transaction when the backend finishes pg_sleep(0.5)!
        let _ = pool_for_cancel
            .begin_with("BEGIN; SELECT pg_sleep(0.5)")
            .await;
    });

    // Wait until PG confirms `prewarm_pid` is actively running inside `begin_with`!
    let wait_deadline = Instant::now() + Duration::from_secs(5);
    let mut observed_in_begin_with = false;
    while Instant::now() < wait_deadline {
        let active_in_begin: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE pid = $1 AND state = 'active' AND query LIKE '%pg_sleep(0.5)%'",
        )
        .bind(prewarm_pid)
        .fetch_one(su)
        .await
        .map_err(|e| e.to_string())?;
        if active_in_begin > 0 {
            observed_in_begin_with = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        observed_in_begin_with,
        "test must prove backend entered `begin_with` before cancelling"
    );

    // Abort task strictly while mid-`begin_with`!
    cancel_handle.abort();
    let join_res = cancel_handle.await;
    assert!(
        matches!(join_res, Err(ref e) if e.is_cancelled()),
        "task must be cancelled mid-`begin_with`"
    );

    // Next borrower on the same max_connections=1 pool MUST receive a clean idle connection
    // (either sqlx rolled back on cancel or the release probe discarded the dirty backend)!
    let row = sqlx::raw_sql(
        "SELECT pg_backend_pid(), now()::text, statement_timestamp()::text, (now() = statement_timestamp())",
    )
    .fetch_one(&pool)
    .await
    .map_err(|e| e.to_string())?;
    let post_cancel_pid: i32 = row.get(0);
    let eq: bool = row.get(3);
    assert!(
        eq,
        "next borrower after mid-`begin_with` cancellation must see clean idle transaction state"
    );
    let post_cancel_idle_in_tx: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
         WHERE usename = 'aifina_runtime'
           AND (application_name = $1 OR pid IN ($2, $3))
           AND state = 'idle in transaction'",
    )
    .bind(cancel_app_name)
    .bind(prewarm_pid)
    .bind(post_cancel_pid)
    .fetch_one(su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        post_cancel_idle_in_tx, 0,
        "mid-`begin_with` cancellation must leave 0 idle in transaction connections"
    );

    // Also explicitly return a connection with an open transaction (`BEGIN` via raw_sql)
    // to prove the `after_release` probe discards dirty connections (new pg_backend_pid!).
    let dirty_pid: i32 = {
        let mut conn = pool.acquire().await.map_err(|e| e.to_string())?;
        let pid: i32 = sqlx::raw_sql("SELECT pg_backend_pid()")
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| e.to_string())?
            .get(0);
        sqlx::raw_sql("BEGIN")
            .execute(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
        // Ensure at least 1ms passes or second statement runs so now() != statement_timestamp()
        let _ = sqlx::raw_sql("SELECT 1")
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
        pid
    };
    let clean_pid: i32 = {
        let mut conn = pool.acquire().await.map_err(|e| e.to_string())?;
        let row = sqlx::raw_sql("SELECT pg_backend_pid(), (now() = statement_timestamp())")
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
        let pid: i32 = row.get(0);
        let is_clean: bool = row.get(1);
        assert!(is_clean, "re-acquired connection must be clean idle");
        pid
    };
    assert_ne!(
        dirty_pid, clean_pid,
        "after_release probe must discard dirty connection and allocate a clean backend"
    );

    let idle_in_tx_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
         WHERE usename = 'aifina_runtime'
           AND (application_name = $1 OR pid IN ($2, $3, $4))
           AND state = 'idle in transaction'",
    )
    .bind(cancel_app_name)
    .bind(prewarm_pid)
    .bind(dirty_pid)
    .bind(clean_pid)
    .fetch_one(su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        idle_in_tx_count, 0,
        "pg_stat_activity must have 0 idle in transaction"
    );

    let next_org_guc: Option<String> = sqlx::query_scalar("SELECT axioma.current_org_id()")
        .fetch_one(&pool)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        next_org_guc, None,
        "next borrower must see clean tenant state"
    );
    Ok(())
}
