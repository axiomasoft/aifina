//! Rebuild projections for predecessor entries whose historical seals already exist.
use super::migration::backend;
use crate::PgStoreError;
pub(super) async fn recover(
    conn: &mut sqlx::PgConnection,
    org: &str,
    id: &str,
) -> Result<(), PgStoreError> {
    for query in [
        include_str!("../../../sql/universal_journal/queries/project_account_day.sql"),
        include_str!("../../../sql/universal_journal/queries/project_analytic_month.sql"),
        include_str!("../../../sql/universal_journal/queries/project_corr_month.sql"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(query.to_owned()))
            .bind(org)
            .bind(id)
            .execute(&mut *conn)
            .await
            .map_err(backend)?;
    }
    Ok(())
}
