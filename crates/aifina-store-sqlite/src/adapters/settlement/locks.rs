//! SQLite single-writer lock verification (`BEGIN IMMEDIATE` + configured busy_timeout).

use aifina_core::ProblemDetails;
use rusqlite::{Connection, TransactionState};

use super::db_err;

/// Verifies the SQLite connection holds the database write lock inside a transaction.
///
/// `lock_contracts` has no per-contract lock on SQLite: the single writer is the lock. A
/// `BEGIN DEFERRED` transaction is not enough, because it reads from a snapshot and only
/// upgrades to a writer later, so the state must already be `Write`.
pub(crate) fn verify_writer_lock(conn: &Connection) -> Result<(), ProblemDetails> {
    let state = conn
        .transaction_state(None::<&str>)
        .map_err(|e| db_err(format!("cannot read SQLite transaction state: {e}")))?;
    if conn.is_autocommit() || state != TransactionState::Write {
        return Err(db_err(
            "settlement clearing requires an active SQLite BEGIN IMMEDIATE transaction",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::verify_writer_lock;
    use rusqlite::Connection;

    #[test]
    fn only_an_immediate_transaction_counts_as_the_writer_lock() -> Result<(), rusqlite::Error> {
        let conn = Connection::open_in_memory()?;
        assert!(verify_writer_lock(&conn).is_err(), "no transaction");

        conn.execute_batch("BEGIN DEFERRED")?;
        assert!(
            verify_writer_lock(&conn).is_err(),
            "deferred, nothing written yet"
        );
        conn.execute_batch("ROLLBACK")?;

        conn.execute_batch("BEGIN IMMEDIATE")?;
        assert!(
            verify_writer_lock(&conn).is_ok(),
            "immediate holds the write lock"
        );
        conn.execute_batch("ROLLBACK")?;
        Ok(())
    }
}
