//! Rebuild projections for predecessor entries whose historical seals already exist.
use super::migration::backend;
use crate::standalone_db_opener::SqliteOpenError;
pub(super) fn recover(
    conn: &rusqlite::Connection,
    org: &str,
    id: &str,
) -> Result<(), SqliteOpenError> {
    for query in [
        include_str!("../../../sql/universal_journal/queries/project_account_day.sql"),
        include_str!("../../../sql/universal_journal/queries/project_analytic_month.sql"),
        include_str!("../../../sql/universal_journal/queries/project_corr_month.sql"),
    ] {
        conn.execute(query, [org, id]).map_err(backend)?;
    }
    Ok(())
}
