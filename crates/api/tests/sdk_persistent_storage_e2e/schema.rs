//! Exercise the real cluster bootstrap and installer under the non-superuser migrator.
#![forbid(unsafe_code)]

use super::*;
use aifina_schema_gen::sdk_domain_tables::SDK_TENANT_TABLES;
use aifina_store_pg::sdk_adapters::SDK_PG19_SCHEMA_SQL;

pub(super) async fn upgrade_as_migrator(
    pod: &Pod,
    replica: &Replica,
    user: &BearerSession,
) -> Result {
    let migrator = PgPool::connect(&pod.db.dsn("aifina_migrator", "aifina_mig_pw")).await?;
    let restricted: bool = sqlx::query_scalar(
        "SELECT NOT rolcreaterole AND NOT rolsuper AND NOT rolbypassrls
            AND NOT pg_has_role(current_user, 'aifina_sdk_outbox_relay', 'MEMBER')
         FROM pg_roles WHERE rolname=current_user",
    )
    .fetch_one(&migrator)
    .await?;
    assert!(restricted);

    // Reproduce the six tables accepted by the former probe using the actual column DDL.
    for table in [
        "sdk_documents",
        "sdk_custom_catalogs",
        "sdk_outbox",
        "sdk_object_versions",
        "sdk_studio_search_index",
        "sdk_closed_periods",
    ] {
        let start = format!("CREATE TABLE IF NOT EXISTS {table} (");
        let ddl = SDK_PG19_SCHEMA_SQL
            .split(';')
            .map(str::trim)
            .find(|stmt| stmt.starts_with(&start))
            .ok_or("missing SDK table DDL")?;
        let suffix = match table {
            "sdk_studio_search_index" | "sdk_object_versions" => "org_iso",
            _ => "org_isolation",
        };
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "{ddl};
             ALTER TABLE {table} ENABLE ROW LEVEL SECURITY;
             ALTER TABLE {table} FORCE ROW LEVEL SECURITY;
             CREATE POLICY {table}_{suffix} ON {table} TO PUBLIC
                 USING (org_id=current_setting('app.org_id', true));"
        )))
        .execute(&migrator)
        .await?;
    }
    assert_eq!(
        replica.ready(503).await?["code"],
        "aifina.storage.schema_missing"
    );
    PgSdkAdapterBundle::apply_schema(&migrator).await?;
    let paired: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (
            SELECT tablename FROM pg_policies
            WHERE schemaname='public' AND tablename=ANY($1::text[])
            GROUP BY tablename
            HAVING bool_and(NOT ('public'=ANY(roles))
                        AND strpos(concat_ws(' ',qual,with_check), 'app.org_id') = 0)
               AND bool_or(permissive='RESTRICTIVE' AND 'axioma_app'=ANY(roles)
                        AND strpos(qual, 'axioma.org_id') > 0)
               AND bool_or(permissive='PERMISSIVE' AND 'axioma_app'=ANY(roles)
                        AND strpos(with_check, 'axioma.org_id') > 0)
        ) AS paired",
    )
    .bind(SDK_TENANT_TABLES)
    .fetch_one(&migrator)
    .await?;
    assert_eq!(paired, 29);
    replica.ready(200).await?;

    // FORCE RLS must let the migration probe distinguish empty from invisible.
    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(&tenant(user), 1, false)?;
    let mut tx = begin_read_tx(&migrator, &prologue).await?;
    aifina_store_pg::migration::verify_sdk_migration_scope_pg(tx.conn(), user.org_id.as_str())
        .await?;
    tx.commit().await?;
    sqlx::query("DROP POLICY sdk_documents_migrator_scope ON sdk_documents")
        .execute(&migrator)
        .await?;
    let mut tx = begin_read_tx(&migrator, &prologue).await?;
    let hidden =
        aifina_store_pg::migration::verify_sdk_migration_scope_pg(tx.conn(), user.org_id.as_str())
            .await
            .err()
            .ok_or("owner silently accepted invisible SDK data")?;
    assert!(hidden.to_string().contains("visibility"));
    tx.rollback().await?;

    // With all tables present, dropping only ONE role's restrictive policy must fail readiness.
    sqlx::raw_sql(
        "DO $$ BEGIN
            IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
                CREATE ROLE aifina_app NOLOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE;
            END IF;
         END $$;",
    )
    .execute(&pod.admin)
    .await?;
    PgSdkAdapterBundle::apply_schema(&migrator).await?;
    replica.ready(200).await?;
    sqlx::query("DROP POLICY sdk_documents_axioma_app_tenant ON sdk_documents")
        .execute(&migrator)
        .await?;
    assert_eq!(
        replica.ready(503).await?["code"],
        "aifina.storage.schema_missing"
    );
    // Weakened restrictive predicate that only checks non-empty GUC must NOT satisfy readiness.
    sqlx::query(
        "CREATE POLICY sdk_documents_axioma_app_tenant ON sdk_documents
         AS RESTRICTIVE FOR ALL TO axioma_app
         USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
         WITH CHECK (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)",
    )
    .execute(&migrator)
    .await?;
    assert_eq!(
        replica.ready(503).await?["code"],
        "aifina.storage.schema_missing"
    );
    PgSdkAdapterBundle::apply_schema(&migrator).await?;
    Ok(())
}

pub(super) async fn reject_incomplete_snapshot(pod: &Pod, user: &BearerSession) -> Result {
    use aifina_store_pg::migration::{MigrationEndpoint, export_consistent_snapshot_with_boundary};

    let source = MigrationEndpoint::Pg {
        migrator_pool: PgPool::connect(&pod.db.dsn("aifina_migrator", "aifina_mig_pw")).await?,
    };
    aifina_store_pg::apply_data_plane_p23_migrations(&pod.admin).await?;
    let snapshot = export_consistent_snapshot_with_boundary(
        &source,
        user.tenant_id.as_str(),
        user.org_id.as_str(),
        1,
    )
    .await?;
    assert_eq!(snapshot.tables["sdk_documents"].len(), 1);

    // Discover even an ungranted table, which a migrator cannot enumerate via information_schema.
    sqlx::query("CREATE TABLE sdk_unregistered(org_id TEXT NOT NULL)")
        .execute(&pod.admin)
        .await?;
    let unknown = export_consistent_snapshot_with_boundary(
        &source,
        user.tenant_id.as_str(),
        user.org_id.as_str(),
        1,
    )
    .await
    .err()
    .ok_or("unregistered SDK table omitted from snapshot")?;
    assert!(
        unknown.to_string().contains("sdk_unregistered"),
        "{unknown}"
    );
    sqlx::query("DROP TABLE sdk_unregistered")
        .execute(&pod.admin)
        .await?;

    // Restrictive policy drift hiding populated rows must fail visibility verification,
    // never look like an empty organization.
    sqlx::query(
        "CREATE POLICY drift_hide_docs ON sdk_documents
         AS RESTRICTIVE FOR SELECT TO aifina_migrator USING (false)",
    )
    .execute(&pod.admin)
    .await?;
    let hidden = export_consistent_snapshot_with_boundary(
        &source,
        user.tenant_id.as_str(),
        user.org_id.as_str(),
        1,
    )
    .await
    .err()
    .ok_or("restrictive drift hid populated SDK data")?;
    assert!(
        hidden.to_string().contains("visibility"),
        "expected visibility error, got: {hidden}"
    );
    sqlx::query("DROP POLICY drift_hide_docs ON sdk_documents")
        .execute(&pod.admin)
        .await?;

    // Permissive scope drift (e.g. checking IS NULL) must also fail visibility verification.
    sqlx::raw_sql(
        "DROP POLICY sdk_documents_migrator_scope ON sdk_documents;
         CREATE POLICY sdk_documents_migrator_scope ON sdk_documents
         AS PERMISSIVE FOR SELECT TO aifina_migrator
         USING (NULLIF(current_setting('axioma.org_id', true), '') IS NULL);",
    )
    .execute(&pod.admin)
    .await?;
    let hidden_scope = export_consistent_snapshot_with_boundary(
        &source,
        user.tenant_id.as_str(),
        user.org_id.as_str(),
        1,
    )
    .await
    .err()
    .ok_or("permissive scope drift hid populated SDK data")?;
    assert!(
        hidden_scope.to_string().contains("visibility"),
        "expected visibility error, got: {hidden_scope}"
    );
    PgSdkAdapterBundle::apply_schema(&pod.admin).await?;
    Ok(())
}
