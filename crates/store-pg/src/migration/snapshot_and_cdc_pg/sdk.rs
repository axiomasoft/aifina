//! Fail closed on catalog drift, including default-deny policies hiding an entire table.
use crate::pool_factory::PgStoreError;
use aifina_schema_gen::sdk_domain_tables::SDK_TENANT_TABLES;
use sqlx::PgConnection;

/// Verify tenant visibility and capture on a scoped connection before reading the snapshot.
pub async fn verify_sdk_migration_scope_pg(
    conn: &mut PgConnection,
    org_id: &str,
) -> Result<(), PgStoreError> {
    let invalid: Option<String> = sqlx::query_scalar(
        "WITH actual AS (
            SELECT c.oid,c.relname::text AS name,c.relrowsecurity AND c.relforcerowsecurity AS forced
            FROM pg_class c JOIN pg_attribute a ON c.oid=a.attrelid
            WHERE c.relnamespace='public'::regnamespace AND c.relkind IN ('r','p')
              AND starts_with(c.relname,'sdk_') AND a.attname='org_id' AND NOT a.attisdropped
        ), policies AS (
            SELECT p.polrelid, p.polpermissive,
                regexp_replace(pg_get_expr(p.polqual,p.polrelid),'::text','','g') AS predicate
            FROM pg_policy p WHERE p.polcmd IN ('*','r') AND
                (0=ANY(p.polroles) OR EXISTS (
                    SELECT FROM pg_roles r WHERE r.oid=ANY(p.polroles) AND pg_has_role(r.oid,'USAGE')))
        )
        SELECT name FROM actual a FULL JOIN unnest($1::text[]) expected(name) USING(name)
        WHERE a.oid IS NULL OR expected.name IS NULL OR NOT forced
           OR current_setting('axioma.org_id',true) IS DISTINCT FROM $2
           OR NOT EXISTS (SELECT FROM policies WHERE polrelid=a.oid AND polpermissive
                AND predicate='(NULLIF(current_setting(''axioma.org_id'', true), '''') IS NOT NULL)')
           OR NOT coalesce((SELECT bool_and(predicate IS NOT DISTINCT FROM
                '(org_id = NULLIF(current_setting(''axioma.org_id'', true), ''''))')
                FROM policies WHERE polrelid=a.oid AND NOT polpermissive),false)
           OR (to_regclass('public.sys_migration_cdc_log') IS NOT NULL AND NOT EXISTS (
                SELECT FROM pg_trigger WHERE tgrelid=a.oid AND tgenabled IN ('O','A')
                    AND tgfoid=to_regprocedure('axioma.capture_sdk_change()') AND tgtype=29))
        LIMIT 1",
    )
    .bind(SDK_TENANT_TABLES)
    .bind(org_id)
    .fetch_optional(conn)
    .await
    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    if let Some(table) = invalid {
        return Err(PgStoreError::Backend(format!(
            "cannot verify SDK migration catalog, visibility or CDC for {table}"
        )));
    }
    Ok(())
}

/// Explicit replay keys do not advance BIGSERIAL. Serialize the high-water update
/// with ordinary inserts, and never rewind a sequence used by another tenant.
pub(super) async fn advance_sequences(
    conn: &mut PgConnection,
    org_id: &str,
    changed: impl Fn(&str) -> bool,
) -> Result<(), PgStoreError> {
    for spec in aifina_schema_gen::sdk_domain_tables::tenant_tables()
        .filter(|s| s.has_sequence() && changed(s.name))
    {
        let table = spec.name;
        let seq = format!("public.{table}_seq_seq");
        let high: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT max(seq) FROM public.{table} WHERE org_id=$1"
        )))
        .bind(org_id)
        .fetch_one(&mut *conn)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        if let Some(high) = high {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "LOCK TABLE public.{table} IN SHARE ROW EXCLUSIVE MODE;
                 SELECT setval('{seq}',{high}) FROM {seq}
                 WHERE last_value<{high} OR (last_value={high} AND NOT is_called)"
            )))
            .execute(&mut *conn)
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        }
    }
    Ok(())
}
