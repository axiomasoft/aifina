//! Run an inspection or seed change under the original encrypted writer lock.
use super::{Check, encrypted_connection};
use aifina_store_sqlite::rusqlite::{Connection, Transaction, TransactionBehavior};
use std::path::Path;

pub(super) fn inspect<T>(dir: &str, f: impl FnOnce(&Connection) -> Check<T>) -> Check<T> {
    Ok(encrypted_connection::with_encrypted_conn(
        Path::new(dir),
        |db| {
            let run = || -> Check<T> {
                let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
                let result = f(&tx)?;
                tx.commit()?;
                Ok(result)
            };
            run().map_err(|e| e.to_string())
        },
    )?)
}
