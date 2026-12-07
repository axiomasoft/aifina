//! SQLite single-writer lock verification (`BEGIN IMMEDIATE` + configured busy_timeout).

use aifina_core::ProblemDetails;
use rusqlite::Connection;

use super::db_err;

/// Verifies the SQLite connection holds an active `BEGIN IMMEDIATE` write transaction.
pub(super) fn verify_writer_lock(conn: &Connection) -> Result<(), ProblemDetails> {
    if conn.is_autocommit() {
        return Err(db_err(
            "settlement clearing requires an active SQLite BEGIN IMMEDIATE transaction",
        ));
    }
    Ok(())
}
