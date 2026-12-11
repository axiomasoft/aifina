use super::fixtures::{TestDatabases, bootstrap_source, seed_pg_org_and_accounts};
use aifina_store_pg::{
    MigrationEndpoint, PoolProfile, TenantPrologueCtx, begin_write_tx, enable_cdc_capture_drained,
};
use std::time::Duration;

#[tokio::test]
async fn two_coordinators_queue_exclusively_behind_a_regular_writer() -> Result<(), String> {
    let pg = TestDatabases::migration("coordinator_lock", None).await?;
    let admin = bootstrap_source(&pg).await?;
    let ctx = TenantPrologueCtx {
        tenant_id: "ten_01J00000000000000000000501".into(),
        org_id: "org_01J00000000000000000000501".into(),
        actor_id: "usr_01J00000000000000000000501".into(),
        active_persona: "builtin.owner".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: false,
        sandbox: false,
        placement_epoch: 1,
    };
    seed_pg_org_and_accounts(&admin, &ctx.tenant_id, &ctx.org_id, 1, "ACTIVE", false).await?;
    let runtime = pg.pool(pg.src_db, PoolProfile::HttpOltp, 1).await?;
    let mut writer = begin_write_tx(&runtime, &ctx)
        .await
        .map_err(|e| e.to_string())?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(writer.conn())
        .await
        .map_err(|e| e.to_string())?;
    let source = MigrationEndpoint::Pg {
        migrator_pool: pg.pool(pg.src_db, PoolProfile::DirectMigrator, 2).await?,
    };
    let observe = async {
        let locks = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let locks: (i64, i64, i64) = sqlx::query_as(
                    "WITH org_lock AS (
                         SELECT database, classid, objid, objsubid FROM pg_locks
                         WHERE pid=$1 AND locktype='advisory' AND mode='ShareLock' AND granted
                     ), coordinators AS (
                         SELECT pid, mode, granted FROM pg_locks JOIN org_lock USING (database, classid, objid, objsubid)
                         WHERE locktype='advisory' AND pid <> $1
                     )
                     SELECT count(*) FILTER (WHERE NOT granted),
                            count(*) FILTER (WHERE NOT granted AND mode='ExclusiveLock'),
                            count(*) FILTER (WHERE granted AND mode='ShareLock')
                     FROM coordinators"
                ).bind(pid).fetch_one(&admin).await.map_err(|e| e.to_string())?;
                if locks.0 == 2 { return Ok::<_, String>(locks); }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.map_err(|_| "coordinators did not reach the writer's organization lock")??;
        writer.commit().await.map_err(|e| e.to_string())?;
        Ok::<_, String>(locks)
    };
    let coord = || enable_cdc_capture_drained(&source, &ctx.tenant_id, &ctx.org_id, 1, 2000);
    let (observed, first, second) = tokio::join!(observe, coord(), coord());
    assert_eq!(
        observed?,
        (2, 2, 0),
        "both coordinators must wait exclusively without first holding the writer's shared lock"
    );
    first.map_err(|e| e.to_string())?;
    second.map_err(|e| e.to_string())?;
    Ok(())
}
