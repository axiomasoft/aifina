//! Process a durable request outside the schema publication transaction.
use crate::{
    Pg19PodMaintenanceCoordinator, PgStoreError, PlacementRouter, TenantPrologueCtx, begin_read_tx,
    begin_write_tx,
};
use aifina_store_sqlite::adapters::metadata::studio_index as jobs;
use sqlx::{AssertSqlSafe, Connection};

fn failure(e: impl std::fmt::Display) -> PgStoreError {
    PgStoreError::Backend(e.to_string())
}

/// Build one queued expression index per branch on the placed pod.
pub async fn build(
    router: &PlacementRouter,
    tenant: String,
    org: String,
    epoch: i64,
) -> Result<(), PgStoreError> {
    build_on_pod(router, tenant, org, epoch, None).await
}

/// Run the same worker against an explicitly pinned direct endpoint for a mapped pod.
/// Both configured and mapped connections must pass the migrator role and port checks.
pub async fn build_on_pod(
    router: &PlacementRouter,
    tenant: String,
    org: String,
    epoch: i64,
    endpoint: Option<(&str, u16)>,
) -> Result<(), PgStoreError> {
    let route = router.resolve(&org).await?;
    if let Some((path, key)) = router.sqlite_pod_for(&route.pod_id) {
        return tokio::task::spawn_blocking(move || {
            let mut writer = crate::migration::snapshot_and_cdc_sqlite::open_sqlite_migrator(
                &path,
                key.as_ref(),
            )?;
            let tx = writer
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(failure)?;
            aifina_store_sqlite::adapters::journal::analytics::verify_placement(&tx, &org, epoch)
                .map_err(PgStoreError::Metadata)?;
            jobs::build(&tx, &org).map_err(PgStoreError::Metadata)?;
            tx.commit().map_err(failure)
        })
        .await
        .map_err(failure)?;
    }
    for sandbox in [false, true] {
        let ctx = TenantPrologueCtx {
            tenant_id: tenant.clone(),
            org_id: org.clone(),
            actor_id: "sys:studio".into(),
            active_persona: "sys.worker".into(),
            visible_direction_ids: "*".into(),
            read_sensitive: false,
            sandbox,
            placement_epoch: epoch,
        };
        // The global admission guard rejects sandbox writes, including an empty
        // poll. Check for work read-only, then fence actual DDL before it starts.
        let mut tx = if sandbox {
            begin_read_tx(&route.rw_pool, &ctx).await?
        } else {
            begin_write_tx(&route.rw_pool, &ctx).await?
        };
        let job = sqlx::query_as::<_, (String, String)>(jobs::NEXT)
            .bind(&org)
            .bind(sandbox)
            .fetch_optional(tx.conn())
            .await
            .map_err(failure)?;
        tx.commit().await?;
        if let Some((entity, field)) = job {
            if sandbox {
                begin_write_tx(&route.rw_pool, &ctx).await?.commit().await?;
            }
            let direct = if let Some((dsn, port)) = endpoint {
                Pg19PodMaintenanceCoordinator::connect_direct_migrator_on_port(dsn, port, 1).await?
            } else {
                let config = std::env::var("AIFINA_STUDIO_DIRECT_DSNS")
                    .map_err(|_| failure("Studio direct pod DSNs unavailable"))?;
                let dsns: std::collections::BTreeMap<String, String> =
                    serde_json::from_str(&config).map_err(failure)?;
                Pg19PodMaintenanceCoordinator::connect_direct_migrator(
                    dsns.get(&route.pod_id)
                        .ok_or_else(|| failure("missing Studio direct pod DSN"))?,
                    1,
                )
                .await?
            };
            let options = direct
                .connect_options()
                .as_ref()
                .clone()
                .options([("lock_timeout", "2s")]);
            let mut ddl = sqlx::PgConnection::connect_with(&options)
                .await
                .map_err(failure)?;
            let database: String = sqlx::query_scalar("SELECT current_database()")
                .fetch_one(&mut ddl)
                .await
                .map_err(failure)?;
            if database != route.db_name {
                return Err(failure("Studio direct database differs from placement"));
            }
            let (name, sql) =
                jobs::statement(&entity, &field, true).map_err(PgStoreError::Metadata)?;
            // The physical index is shared across orgs and branches. A concurrent build
            // also has indisvalid=false until its final scan. Never drop another worker's build.
            if !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock(hashtextextended($1,0))")
                .bind(&name)
                .fetch_one(&mut ddl)
                .await
                .map_err(failure)?
            {
                continue;
            }
            let valid = inspect(&mut ddl, &name, &entity, &field).await?;
            if valid == Some(false) {
                sqlx::query(AssertSqlSafe(format!(
                    "DROP INDEX CONCURRENTLY IF EXISTS public.{name}"
                )))
                .execute(&mut ddl)
                .await
                .map_err(failure)?;
            }
            if valid != Some(true) {
                sqlx::query(AssertSqlSafe(sql))
                    .execute(&mut ddl)
                    .await
                    .map_err(|e| match e.as_database_error().and_then(|db| db.code()) {
                        Some(code) => failure(format!("{code}: Studio index creation failed")),
                        None => failure(e),
                    })?;
                if inspect(&mut ddl, &name, &entity, &field).await? != Some(true) {
                    return Err(failure("Studio expression index is not ready"));
                }
            }
            let mut tx = begin_write_tx(&route.rw_pool, &ctx).await?;
            sqlx::query(jobs::READY)
                .bind(&org)
                .bind(sandbox)
                .bind(entity)
                .bind(field)
                .execute(tx.conn())
                .await
                .map_err(failure)?;
            tx.commit().await?;
        }
    }
    Ok(())
}

async fn inspect(
    ddl: &mut sqlx::PgConnection,
    name: &str,
    entity: &str,
    field: &str,
) -> Result<Option<bool>, PgStoreError> {
    let row = sqlx::query_as::<_,(bool,String)>(
        "SELECT indisvalid,pg_get_indexdef(indexrelid) FROM pg_index WHERE indexrelid=to_regclass($1)"
    ).bind(format!("public.{name}")).fetch_optional(ddl).await.map_err(failure)?;
    let Some((valid, definition)) = row else {
        return Ok(None);
    };
    let expected = format!(
        "CREATE INDEX {name} ON public.cst_record USING btree (org_id, is_sandbox, entity_key, ((data_json ->> '{field}'::text))) WHERE (entity_key = '{entity}'::text)"
    );
    if definition != expected {
        return Err(failure("unexpected Studio index definition"));
    }
    Ok(Some(valid))
}
