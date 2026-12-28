//! Replace the predecessor row images in one locked transaction. Foreign keys remain enabled.
use super::migration::backend;
use crate::PgStoreError;
pub(super) async fn replace(conn: &mut sqlx::PgConnection) -> Result<(), PgStoreError> {
    sqlx::raw_sql(include_str!(
        "../../../sql/universal_journal/queries/replace_history.sql"
    ))
    .execute(conn)
    .await
    .map_err(backend)?;
    Ok(())
}
