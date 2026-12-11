//! PII-safe wrapping of raw `sqlx::Error` values into [`aifina_ports::SanitizedDbError`].
//!
//! Strictly strips PostgreSQL `DETAIL`, `HINT`, `CONTEXT`, and raw row/parameter values
//! (INN, SNILS, IBAN, names) before any error reaches logs, telemetry, or RFC 9457 responses.

use aifina_ports::{SanitizedDbError, strip_driver_detail_and_hint};

/// Converts a raw [`sqlx::Error`] and its parameterized SQL statement into a PII-free
/// [`SanitizedDbError`] containing only `sqlstate`, `constraint_name`, `table`, and a
/// literal-stripped `query_fingerprint`.
#[must_use]
pub fn sanitize_sqlx_error(err: &sqlx::Error, sql: &str) -> SanitizedDbError {
    match err {
        sqlx::Error::Database(db_err) => {
            let code = db_err.code();
            SanitizedDbError::from_raw_parts(
                code.as_deref(),
                db_err.constraint(),
                db_err.table(),
                sql,
            )
        }
        sqlx::Error::PoolTimedOut => {
            SanitizedDbError::from_raw_parts(Some("57014"), None, None, sql)
        }
        sqlx::Error::RowNotFound => {
            SanitizedDbError::from_raw_parts(Some("P0002"), None, None, sql)
        }
        _ => SanitizedDbError::from_raw_parts(None, None, None, sql),
    }
}

/// Converts a raw [`sqlx::Error`] without an explicit SQL string into a PII-free [`SanitizedDbError`].
#[must_use]
pub fn sanitize_sqlx_error_without_sql(err: &sqlx::Error) -> SanitizedDbError {
    sanitize_sqlx_error(err, "")
}

/// Strips PostgreSQL `DETAIL:` / `HINT:` / `KEY (...)` clauses from any diagnostic string before
/// storing in internal `PgStoreError` variants.
#[must_use]
pub fn scrub_pg_driver_message(raw: &str) -> String {
    let cleaned = strip_driver_detail_and_hint(raw);
    if cleaned.is_empty() {
        "database error".to_owned()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_pg_driver_message_eliminates_detail_hint_and_pii_values() {
        let raw = "ERROR: duplicate key value violates unique constraint \"uq_party_tax_id\"\n\
                   DETAIL: Key (inn)=(7707083893) already exists.\n\
                   HINT: Resolve duplicate tax identifier.";
        let scrubbed = scrub_pg_driver_message(raw);
        assert!(!scrubbed.contains("DETAIL"));
        assert!(!scrubbed.contains("HINT"));
        assert!(!scrubbed.contains("7707083893"));
        assert!(!scrubbed.contains("Key ("));

        let sanitized = SanitizedDbError::from_raw_parts(
            Some("23505"),
            Some("uq_party_tax_id"),
            Some("pty_party"),
            "INSERT INTO pty_party (inn) VALUES ('7707083893')",
        );
        let rendered = sanitized.to_string();
        assert!(!rendered.contains("7707083893"));
        assert_eq!(sanitized.to_problem_details().status, 409);
    }
}
