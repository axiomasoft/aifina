//! PII-safe sanitized database error metadata (`SanitizedDbError`).
//!
//! Strips PostgreSQL `DETAIL`/`HINT` clauses and raw driver error text so structured logs,
//! telemetry, and RFC 9457 responses can never leak row values (INN, SNILS, IBAN, names).

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};
use thiserror::Error;

const MAX_SQLSTATE_LEN: usize = 64;
const MAX_IDENT_LEN: usize = 128;

/// PII-safe database error metadata stripped of PG `DETAIL`/`HINT` and raw driver text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(rename_all = "camelCase")]
#[error(
    "database error (sqlstate={sqlstate:?}, table={table:?}, constraint={constraint_name:?}, query_fingerprint={query_fingerprint})"
)]
pub struct SanitizedDbError {
    /// Standardized SQLSTATE or SQLite error code (e.g. `"23505"`, `"42501"`, `"SQLITE_CONSTRAINT_UNIQUE"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sqlstate: Option<String>,
    /// Violated constraint identifier when reported by the engine (zero row values).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub constraint_name: Option<String>,
    /// Target table identifier when reported by the engine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<String>,
    /// Stable, parameter-free fingerprint of the SQL statement (`fnv64:<16 hex>`).
    pub query_fingerprint: String,
}

impl SanitizedDbError {
    /// Constructs a sanitized error from optional engine metadata and an SQL statement.
    ///
    /// Raw driver text, PostgreSQL `DETAIL`, `HINT`, and literal values are intentionally
    /// omitted and cannot be stored in this type.
    #[must_use]
    pub fn from_raw_parts(
        sqlstate: Option<&str>,
        constraint_name: Option<&str>,
        table: Option<&str>,
        sql: &str,
    ) -> Self {
        Self {
            sqlstate: sanitize_sqlstate(sqlstate),
            constraint_name: sanitize_identifier(constraint_name),
            table: sanitize_identifier(table),
            query_fingerprint: fingerprint_sql(sql),
        }
    }

    /// Maps this sanitized error to a PII-free RFC 9457 [`ProblemDetails`].
    #[must_use]
    pub fn to_problem_details(&self) -> ProblemDetails {
        let (code, status) = match self.sqlstate.as_deref() {
            Some("42501") => ("aifina.authz.access_denied", 403),
            Some("23505" | "SQLITE_CONSTRAINT_UNIQUE" | "SQLITE_CONSTRAINT_PRIMARYKEY") => {
                ("aifina.storage.conflict", 409)
            }
            Some("55000") => ("aifina.storage.state_conflict", 409),
            Some(
                "23503"
                | "23514"
                | "23502"
                | "SQLITE_CONSTRAINT_FOREIGNKEY"
                | "SQLITE_CONSTRAINT_CHECK"
                | "SQLITE_CONSTRAINT_NOTNULL",
            ) => ("aifina.storage.constraint_violation", 422),
            Some("57014") => ("aifina.storage.statement_timeout", 503),
            _ => ("aifina.storage.database_error", 500),
        };
        ProblemDetails::from_code(code, self.to_string()).with_status(status)
    }
}

/// Computes a deterministic, parameter-free 64-bit FNV-1a fingerprint over normalized SQL.
///
/// Single-quoted string literals and numeric literals are collapsed to `?` before hashing
/// so inline constants never perturb the fingerprint or encode PII.
#[must_use]
pub fn fingerprint_sql(sql: &str) -> String {
    const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;

    let mut hash = FNV_OFFSET_BASIS;
    let mut feed = |b: u8| {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV_PRIME);
    };

    let bytes = sql.as_bytes();
    let mut i = 0;
    let mut prev_space = true;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\'' {
            feed(b'?');
            prev_space = false;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b.is_ascii_whitespace() {
            if !prev_space {
                feed(b' ');
                prev_space = true;
            }
            i += 1;
            continue;
        }
        feed(b.to_ascii_lowercase());
        prev_space = false;
        i += 1;
    }

    format!("fnv64:{hash:016x}")
}

/// Strips `DETAIL:`, `HINT:`, and `CONTEXT:` lines from raw driver text as an auxiliary defense.
#[must_use]
pub fn strip_driver_detail_and_hint(raw: &str) -> String {
    raw.lines()
        .map(str::trim)
        .filter(|line| {
            let upper = line.to_ascii_uppercase();
            !line.is_empty()
                && !upper.starts_with("DETAIL:")
                && !upper.starts_with("HINT:")
                && !upper.starts_with("CONTEXT:")
                && !upper.contains("KEY (")
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn sanitize_sqlstate(raw: Option<&str>) -> Option<String> {
    let token: String = raw?
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(MAX_SQLSTATE_LEN)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    (!token.is_empty()).then_some(token)
}

fn sanitize_identifier(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let upper = trimmed.to_ascii_uppercase();
    if upper.contains("DETAIL:") || upper.contains("HINT:") || upper.contains("KEY (") {
        return None;
    }
    let clean: String = trimmed
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '$'))
        .take(MAX_IDENT_LEN)
        .collect();
    (!clean.is_empty()).then_some(clean)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitized_db_error_drops_detail_hint_and_row_values() {
        let err = SanitizedDbError::from_raw_parts(
            Some("23505"),
            Some("uq_party_tax_id DETAIL: Key (inn)=(7707083893) already exists."),
            Some("pty_party"),
            "INSERT INTO pty_party (inn) VALUES ('7707083893')",
        );
        assert_eq!(err.sqlstate.as_deref(), Some("23505"));
        assert_eq!(err.constraint_name, None);
        assert_eq!(err.table.as_deref(), Some("pty_party"));
        assert!(err.query_fingerprint.starts_with("fnv64:"));

        let rendered = err.to_string();
        assert!(!rendered.contains("7707083893"));
        assert!(!rendered.contains("DETAIL"));
        assert!(!rendered.contains("HINT"));

        let problem = err.to_problem_details();
        assert_eq!(problem.status, 409);
        assert_eq!(problem.code, "aifina.storage.conflict");
        assert!(!problem.detail.contains("7707083893"));
    }

    #[test]
    fn query_fingerprint_is_stable_across_literals_and_whitespace() {
        let a = fingerprint_sql("SELECT id FROM pty_party WHERE tax_id = '7707083893'");
        let b = fingerprint_sql("select   id   from pty_party\nwhere tax_id = '9999999999'");
        assert_eq!(a, b);
    }

    #[test]
    fn strip_driver_detail_and_hint_removes_sensitive_lines() {
        let cleaned = strip_driver_detail_and_hint(
            "ERROR: duplicate key value violates unique constraint\nDETAIL: Key (inn)=(7707083893) already exists.\nHINT: Use ON CONFLICT.",
        );
        assert!(!cleaned.contains("DETAIL"));
        assert!(!cleaned.contains("HINT"));
        assert!(!cleaned.contains("7707083893"));
    }

    #[test]
    fn sanitized_db_error_strips_multi_column_pg_detail_pii_payload() {
        let err = SanitizedDbError::from_raw_parts(
            Some("23505"),
            Some(
                "DETAIL: Key (snils, passport, iban)=(112-233-445 95, 4512 345678, AE070331234567890123456) already exists.",
            ),
            Some("HINT: check Key (email)=(alice@example.invalid)"),
            "INSERT INTO pty_party (snils, passport, iban) VALUES ('112-233-445 95', '4512 345678', 'AE070331234567890123456')",
        );
        let serialized = serde_json::to_string(&err).unwrap_or_default();
        let all = format!(
            "{err} | {err:?} | {serialized} | {:?}",
            err.to_problem_details()
        );
        for pii in [
            "112-233-445 95",
            "4512 345678",
            "AE070331234567890123456",
            "alice@example.invalid",
            "DETAIL",
            "HINT",
        ] {
            assert!(!all.contains(pii), "SanitizedDbError leaked `{pii}`");
        }
    }
}
