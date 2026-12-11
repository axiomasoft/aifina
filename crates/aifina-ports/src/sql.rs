//! Driver-agnostic SQL bind parameters, typed cells, owned rows, and [`DualDbSqlTx`].
//!
//! Pure Layer 0 contract (`0 sqlx`, `0 rusqlite`, `0 tokio`, `0 axum`) shared across
//! PostgreSQL 19 (`TenantTx`) and SQLite3MC (`LocalImmediateTx`).

use std::collections::BTreeMap;
use std::future::Future;

use aifina_core::{ProblemDetails, TenantCtx};

/// Single-source organization ownership verification SQL shared by PG 19 and SQLite3MC adapters.
pub const VERIFY_ORG_SQL: &str = "SELECT id FROM core_organization WHERE id=$1 AND (tenant_account_id=$2 OR (tenant_account_id IS NULL AND substr(id,5)=substr($2,5)))";

/// Driver-agnostic SQL bind parameter (`$1..$N` placeholders).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqlParam {
    /// Non-null UTF-8 text.
    Text(String),
    /// Nullable UTF-8 text.
    OptText(Option<String>),
    /// Non-null 64-bit signed integer.
    Int(i64),
    /// Nullable 64-bit signed integer.
    OptInt(Option<i64>),
    /// Native boolean (`BOOL` on PG 19, `0`/`1` on SQLite3MC).
    Bool(bool),
    /// Immutable binary payload (`BYTEA` on PG 19, `BLOB` on SQLite3MC).
    Bytes(Vec<u8>),
    /// Canonical JSON text (bound as JSON/JSONB by storage adapters).
    Json(String),
}

impl From<&str> for SqlParam {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

impl From<String> for SqlParam {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<Option<String>> for SqlParam {
    fn from(value: Option<String>) -> Self {
        Self::OptText(value)
    }
}

impl From<i64> for SqlParam {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<Option<i64>> for SqlParam {
    fn from(value: Option<i64>) -> Self {
        Self::OptInt(value)
    }
}

impl From<bool> for SqlParam {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<Vec<u8>> for SqlParam {
    fn from(value: Vec<u8>) -> Self {
        Self::Bytes(value)
    }
}

/// Owned named-column SQL cell value returned by [`DualDbSqlTx::query_rows`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqlCell {
    /// `TEXT` cell.
    Text(String),
    /// `BIGINT`/`INTEGER` cell.
    Int(i64),
    /// `BOOLEAN` cell.
    Bool(bool),
    /// `BYTEA`/`BLOB` cell.
    Blob(Vec<u8>),
}

/// Owned named-column row map shared across PG 19 and SQLite3MC queries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SqlRow(pub BTreeMap<String, SqlCell>);

fn decode_err(detail: String) -> ProblemDetails {
    ProblemDetails::from_code("aifina.storage.column_decode_error", detail).with_status(500)
}

impl SqlRow {
    /// Borrows a required `TEXT` column.
    pub fn text(&self, col: &str) -> Result<&str, ProblemDetails> {
        match self.0.get(col) {
            Some(SqlCell::Text(v)) => Ok(v),
            _ => Err(decode_err(format!("missing text col `{col}`"))),
        }
    }

    /// Reads a required `TEXT` column as an owned [`String`].
    pub fn s(&self, col: &str) -> Result<String, ProblemDetails> {
        self.text(col).map(ToOwned::to_owned)
    }

    /// Reads an optional `TEXT` column (`None` when SQL `NULL` or absent).
    pub fn os(&self, col: &str) -> Result<Option<String>, ProblemDetails> {
        match self.0.get(col) {
            None => Ok(None),
            Some(SqlCell::Text(v)) => Ok(Some(v.clone())),
            _ => Err(decode_err(format!("invalid opt text col `{col}`"))),
        }
    }

    /// Reads a required `INTEGER`/`BIGINT` column.
    pub fn i(&self, col: &str) -> Result<i64, ProblemDetails> {
        match self.0.get(col) {
            Some(SqlCell::Int(v)) => Ok(*v),
            _ => Err(decode_err(format!("missing int col `{col}`"))),
        }
    }

    /// Reads an optional `INTEGER`/`BIGINT` column (`None` when SQL `NULL` or absent).
    pub fn oi(&self, col: &str) -> Result<Option<i64>, ProblemDetails> {
        match self.0.get(col) {
            None => Ok(None),
            Some(SqlCell::Int(v)) => Ok(Some(*v)),
            _ => Err(decode_err(format!("invalid opt int col `{col}`"))),
        }
    }

    /// Reads a required boolean column (`BOOL` on PG or `INTEGER != 0` on SQLite).
    pub fn b(&self, col: &str) -> Result<bool, ProblemDetails> {
        match self.0.get(col) {
            Some(SqlCell::Bool(v)) => Ok(*v),
            Some(SqlCell::Int(v)) => Ok(*v != 0),
            _ => Err(decode_err(format!("missing bool col `{col}`"))),
        }
    }

    /// Reads a required `BYTEA`/`BLOB` column.
    pub fn blob(&self, col: &str) -> Result<Vec<u8>, ProblemDetails> {
        match self.0.get(col) {
            Some(SqlCell::Blob(v)) => Ok(v.clone()),
            _ => Err(decode_err(format!("missing blob col `{col}`"))),
        }
    }

    /// Projects non-binary cells into a deterministic `col -> text` map.
    #[must_use]
    pub fn to_text_map(&self) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for (col, cell) in &self.0 {
            match cell {
                SqlCell::Text(v) => {
                    out.insert(col.clone(), v.clone());
                }
                SqlCell::Int(v) => {
                    out.insert(col.clone(), v.to_string());
                }
                SqlCell::Bool(v) => {
                    out.insert(col.clone(), v.to_string());
                }
                SqlCell::Blob(_) => {}
            }
        }
        out
    }
}

/// Universal transaction-bound Dual-DB SQL port implemented by PostgreSQL 19 (`TenantTx`)
/// and SQLite3MC (`LocalImmediateTx`).
pub trait DualDbSqlTx {
    /// Acquires a transaction-scoped serialization lock for `(org_id, key)`.
    fn lock_entity(
        &mut self,
        org_id: &str,
        key: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send;

    /// Executes a parameterized `SELECT` returning owned named-column [`SqlRow`] records.
    fn query_rows(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> impl Future<Output = Result<Vec<SqlRow>, ProblemDetails>> + Send;

    /// Executes a parameterized DML statement returning the number of affected rows.
    fn execute(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> impl Future<Output = Result<u64, ProblemDetails>> + Send;

    /// Verifies that `ctx.org_id` belongs to `ctx.tenant_id` inside the active transaction.
    fn verify_org(
        &mut self,
        ctx: &TenantCtx,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_row_decoders_and_param_conversions_work() -> Result<(), Box<dyn std::error::Error>> {
        let mut map = BTreeMap::new();
        map.insert("name".to_owned(), SqlCell::Text("alpha".to_owned()));
        map.insert("count".to_owned(), SqlCell::Int(42));
        map.insert("flag_bool".to_owned(), SqlCell::Bool(true));
        map.insert("flag_int".to_owned(), SqlCell::Int(1));
        map.insert("raw".to_owned(), SqlCell::Blob(vec![1, 2, 3]));
        let row = SqlRow(map);

        assert_eq!(row.text("name")?, "alpha");
        assert_eq!(row.s("name")?, "alpha");
        assert_eq!(row.os("name")?, Some("alpha".to_owned()));
        assert_eq!(row.os("missing")?, None);
        assert_eq!(row.i("count")?, 42);
        assert_eq!(row.oi("count")?, Some(42));
        assert_eq!(row.oi("missing")?, None);
        assert!(row.b("flag_bool")?);
        assert!(row.b("flag_int")?);
        assert_eq!(row.blob("raw")?, vec![1, 2, 3]);
        assert!(row.s("missing").is_err());

        let text_map = row.to_text_map();
        assert_eq!(text_map.get("name").map(String::as_str), Some("alpha"));
        assert_eq!(text_map.get("count").map(String::as_str), Some("42"));
        assert_eq!(text_map.get("flag_bool").map(String::as_str), Some("true"));
        assert!(!text_map.contains_key("raw"));

        assert_eq!(SqlParam::from("x"), SqlParam::Text("x".to_owned()));
        assert_eq!(SqlParam::from(7_i64), SqlParam::Int(7));
        assert_eq!(SqlParam::from(true), SqlParam::Bool(true));
        assert_eq!(SqlParam::from(vec![9_u8]), SqlParam::Bytes(vec![9_u8]));
        Ok(())
    }
}
