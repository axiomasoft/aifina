//! PII-safe wrapping of raw `rusqlite::Error` values into [`aifina_ports::SanitizedDbError`].
//!
//! Strips raw SQLite error strings and inline row values so logs and RFC 9457 responses carry
//! only standardized SQLite constraint/error codes and parameter-free SQL fingerprints.

use aifina_ports::SanitizedDbError;
use rusqlite::ErrorCode;

/// Maps a raw [`rusqlite::Error`] and its SQL statement into a PII-free [`SanitizedDbError`].
#[must_use]
pub fn sanitize_rusqlite_error(err: &rusqlite::Error, sql: &str) -> SanitizedDbError {
    let sqlstate = match err {
        rusqlite::Error::SqliteFailure(ffi_err, _) => Some(match ffi_err.extended_code {
            2067 => "SQLITE_CONSTRAINT_UNIQUE",
            1555 => "SQLITE_CONSTRAINT_PRIMARYKEY",
            787 => "SQLITE_CONSTRAINT_FOREIGNKEY",
            275 => "SQLITE_CONSTRAINT_CHECK",
            1299 => "SQLITE_CONSTRAINT_NOTNULL",
            517 => "SQLITE_BUSY_SNAPSHOT",
            _ => match ffi_err.code {
                ErrorCode::ConstraintViolation => "SQLITE_CONSTRAINT",
                ErrorCode::DatabaseBusy => "SQLITE_BUSY",
                ErrorCode::DatabaseLocked => "SQLITE_LOCKED",
                ErrorCode::ReadOnly => "SQLITE_READONLY",
                ErrorCode::DiskFull => "SQLITE_FULL",
                ErrorCode::DatabaseCorrupt => "SQLITE_CORRUPT",
                _ => "SQLITE_ERROR",
            },
        }),
        rusqlite::Error::QueryReturnedNoRows => Some("SQLITE_NO_ROWS"),
        _ => Some("SQLITE_DRIVER_ERROR"),
    };
    SanitizedDbError::from_raw_parts(sqlstate, None, None, sql)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_rusqlite_error_strips_row_values_and_maps_unique_constraint() {
        let ffi_err = rusqlite::ffi::Error {
            code: ErrorCode::ConstraintViolation,
            extended_code: 2067,
        };
        let err = rusqlite::Error::SqliteFailure(
            ffi_err,
            Some("UNIQUE constraint failed: pty_party.inn = '7707083893'".into()),
        );
        let sanitized =
            sanitize_rusqlite_error(&err, "INSERT INTO pty_party (inn) VALUES ('7707083893')");
        assert_eq!(
            sanitized.sqlstate.as_deref(),
            Some("SQLITE_CONSTRAINT_UNIQUE")
        );
        assert!(!sanitized.to_string().contains("7707083893"));
        let problem = sanitized.to_problem_details();
        assert_eq!(problem.status, 409);
        assert!(!problem.detail.contains("7707083893"));
    }
}
