/// Verify the connected SDK test database's server, application role and tenant isolation.
pub async fn check_role(url: &str) -> Result<bool, sqlx::Error> {
    let mut db = <sqlx::PgConnection as sqlx::Connection>::connect(url).await?;
    sqlx::query_scalar("SELECT current_user='axioma_app' AND current_setting('server_version_num')::integer/10000=19 AND EXISTS(SELECT 1 FROM pg_class WHERE oid='public.agt_confirmation_tokens'::regclass AND relrowsecurity AND relforcerowsecurity)").fetch_one(&mut db).await
}
