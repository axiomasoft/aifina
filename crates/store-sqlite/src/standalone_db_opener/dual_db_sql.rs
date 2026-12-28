//! [`DualDbSqlTx`] implementation for SQLite3MC [`LocalImmediateTx`] and shared SQL helpers.

use std::collections::BTreeMap;
use std::future::{Future, ready};

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::db_error::SanitizedDbError;
use aifina_ports::sql::{DualDbSqlTx, SqlCell, SqlParam, SqlRow, VERIFY_ORG_SQL};
use rusqlite::{Connection, Statement, ffi, types::ValueRef};

use super::LocalImmediateTx;

// Use SQLite's parsed parameter names: $2 may precede $1 and either may recur.
// The SQL itself (including quoted strings and JSON paths) stays byte-for-byte intact.
pub(crate) fn prepare_sql_params<'a>(
    conn: &'a Connection,
    sql: &str,
    args: &[SqlParam],
) -> rusqlite::Result<Statement<'a>> {
    let mut stmt = conn.prepare(sql)?;
    let mut required = 0;
    for slot in 1..=stmt.parameter_count() {
        let n = match stmt.parameter_name(slot) {
            Some(name) if name.starts_with('$') => name[1..]
                .parse::<usize>()
                .ok()
                .filter(|&n| n > 0)
                .ok_or_else(|| rusqlite::Error::InvalidParameterName(name.into()))?,
            _ => slot,
        };
        required = required.max(n);
        let value = args
            .get(n - 1)
            .ok_or(rusqlite::Error::InvalidParameterCount(args.len(), n))?;
        match value {
            SqlParam::Text(s) | SqlParam::Json(s) => stmt.raw_bind_parameter(slot, s)?,
            SqlParam::OptText(s) => stmt.raw_bind_parameter(slot, s)?,
            SqlParam::Int(v) => stmt.raw_bind_parameter(slot, v)?,
            SqlParam::OptInt(v) => stmt.raw_bind_parameter(slot, v)?,
            SqlParam::Bool(b) => stmt.raw_bind_parameter(slot, b)?,
            SqlParam::Bytes(b) => stmt.raw_bind_parameter(slot, b)?,
        }
    }
    if required != args.len() {
        return Err(rusqlite::Error::InvalidParameterCount(args.len(), required));
    }
    Ok(stmt)
}

pub(crate) fn decode_sqlite_rows(stmt: &mut Statement<'_>) -> rusqlite::Result<Vec<SqlRow>> {
    let cols: Vec<String> = stmt.column_names().map(str::to_owned).collect();
    let mut rows = stmt.raw_query();
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let mut map = BTreeMap::new();
        for (idx, name) in cols.iter().enumerate() {
            match row.get_ref(idx)? {
                ValueRef::Null => {}
                ValueRef::Integer(v) => {
                    map.insert(name.clone(), SqlCell::Int(v));
                }
                ValueRef::Text(b) => {
                    let s = std::str::from_utf8(b)
                        .map_err(|e| rusqlite::Error::Utf8Error(idx, e))?
                        .to_owned();
                    map.insert(name.clone(), SqlCell::Text(s));
                }
                ValueRef::Blob(b) => {
                    map.insert(name.clone(), SqlCell::Blob(b.to_vec()));
                }
                ValueRef::Real(_) => {
                    return Err(rusqlite::Error::InvalidColumnType(
                        idx,
                        name.clone(),
                        rusqlite::types::Type::Real,
                    ));
                }
            }
        }
        out.push(SqlRow(map));
    }
    Ok(out)
}

pub(crate) fn sanitize_rusqlite_error(err: &rusqlite::Error, sql: &str) -> SanitizedDbError {
    let sqlstate = match err {
        rusqlite::Error::SqliteFailure(ffi_err, _) => {
            let code = match ffi_err.extended_code {
                ffi::SQLITE_CONSTRAINT_UNIQUE => "SQLITE_CONSTRAINT_UNIQUE".to_owned(),
                ffi::SQLITE_CONSTRAINT_PRIMARYKEY => "SQLITE_CONSTRAINT_PRIMARYKEY".to_owned(),
                ffi::SQLITE_CONSTRAINT_FOREIGNKEY => "SQLITE_CONSTRAINT_FOREIGNKEY".to_owned(),
                ffi::SQLITE_CONSTRAINT_CHECK => "SQLITE_CONSTRAINT_CHECK".to_owned(),
                ffi::SQLITE_CONSTRAINT_NOTNULL => "SQLITE_CONSTRAINT_NOTNULL".to_owned(),
                other => format!("SQLITE_{other}"),
            };
            Some(code)
        }
        _ => None,
    };
    SanitizedDbError::from_raw_parts(sqlstate.as_deref(), None, None, sql)
}

pub(crate) fn lock_entity_sqlite(conn: &Connection) -> Result<(), ProblemDetails> {
    if conn.is_autocommit() {
        return Err(
            SanitizedDbError::from_raw_parts(Some("55000"), None, None, "BEGIN IMMEDIATE")
                .to_problem_details(),
        );
    }
    Ok(())
}

pub(crate) fn execute_sqlite(
    conn: &Connection,
    sql: &str,
    args: &[SqlParam],
) -> Result<u64, ProblemDetails> {
    let mut stmt = prepare_sql_params(conn, sql, args)
        .map_err(|e| sanitize_rusqlite_error(&e, sql).to_problem_details())?;
    let affected = stmt
        .raw_execute()
        .map_err(|e| sanitize_rusqlite_error(&e, sql).to_problem_details())?;
    u64::try_from(affected)
        .map_err(|_| SanitizedDbError::from_raw_parts(None, None, None, sql).to_problem_details())
}

pub(crate) fn query_rows_sqlite(
    conn: &Connection,
    sql: &str,
    args: &[SqlParam],
) -> Result<Vec<SqlRow>, ProblemDetails> {
    let mut stmt = prepare_sql_params(conn, sql, args)
        .map_err(|e| sanitize_rusqlite_error(&e, sql).to_problem_details())?;
    decode_sqlite_rows(&mut stmt).map_err(|e| sanitize_rusqlite_error(&e, sql).to_problem_details())
}

pub(crate) fn verify_org_sqlite(conn: &Connection, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    verify_binding(conn, ctx, None)
}

fn outside_tenant() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.authz.access_denied",
        "organization outside verified tenant",
    )
    .with_status(403)
}

pub(super) fn verify_binding(
    conn: &Connection,
    ctx: &TenantCtx,
    bootstrap: Option<&aifina_core::OrgId>,
) -> Result<(), ProblemDetails> {
    let org = ctx.org_id.as_str();
    let tenant = ctx.tenant_id.as_str();
    let registered = conn
        .prepare_cached(VERIFY_ORG_SQL)
        .and_then(|mut stmt| stmt.exists([org, tenant]))
        .map_err(|_| outside_tenant())?;
    if registered {
        crate::tenant_isolation::bind_tenant_context(conn, ctx).map_err(|_| outside_tenant())?;
        return Ok(());
    }

    // Before the first catalog entry the native tenant and organization share the
    // same ULID. A populated catalog is authoritative even for the original owner.
    if bootstrap == Some(&ctx.org_id)
        && tenant
            .split_once('_')
            .zip(org.split_once('_'))
            .is_some_and(|((_, t), (_, o))| t == o)
        && !conn
            .prepare_cached("SELECT 1 FROM core_organization LIMIT 1")
            .and_then(|mut stmt| stmt.exists([]))
            .map_err(|_| outside_tenant())?
    {
        crate::tenant_isolation::bind_tenant_context(conn, ctx).map_err(|_| outside_tenant())?;
        return Ok(());
    }
    Err(outside_tenant())
}

impl DualDbSqlTx for LocalImmediateTx {
    fn lock_entity(
        &mut self,
        _org_id: &str,
        _key: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        ready(
            self.conn()
                .map_err(|_| {
                    SanitizedDbError::from_raw_parts(Some("55000"), None, None, "BEGIN IMMEDIATE")
                        .to_problem_details()
                })
                .and_then(lock_entity_sqlite),
        )
    }

    fn query_rows(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> impl Future<Output = Result<Vec<SqlRow>, ProblemDetails>> + Send {
        ready(
            self.conn()
                .map_err(|_| {
                    SanitizedDbError::from_raw_parts(Some("55000"), None, None, sql)
                        .to_problem_details()
                })
                .and_then(|conn| query_rows_sqlite(conn, sql, &args)),
        )
    }

    fn execute(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> impl Future<Output = Result<u64, ProblemDetails>> + Send {
        ready(
            self.conn()
                .map_err(|_| {
                    SanitizedDbError::from_raw_parts(Some("55000"), None, None, sql)
                        .to_problem_details()
                })
                .and_then(|conn| execute_sqlite(conn, sql, &args)),
        )
    }

    fn verify_org(
        &mut self,
        ctx: &TenantCtx,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        ready(
            self.conn()
                .map_err(|_| outside_tenant())
                .and_then(|conn| verify_binding(conn, ctx, self.bootstrap_org.as_deref())),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_dual_db_helpers_strip_pii_and_decode_typed_cells()
    -> Result<(), Box<dyn std::error::Error>> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE items (
                id TEXT PRIMARY KEY,
                label TEXT NOT NULL UNIQUE,
                qty INTEGER NOT NULL,
                raw BLOB
             ) STRICT;",
        )?;
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        lock_entity_sqlite(&conn)?;

        let inserted = execute_sqlite(
            &conn,
            "INSERT INTO items (id, label, qty, raw) VALUES ($1, $2, $3, $4)",
            &[
                SqlParam::from("itm_1"),
                SqlParam::from("7707083893"),
                SqlParam::from(5_i64),
                SqlParam::from(vec![1_u8, 2_u8]),
            ],
        )?;
        assert_eq!(inserted, 1);

        let rows = query_rows_sqlite(
            &conn,
            "SELECT id, label, qty, raw FROM items WHERE id = $1",
            &[SqlParam::from("itm_1")],
        )?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].s("id")?, "itm_1");
        assert_eq!(rows[0].i("qty")?, 5);
        assert_eq!(rows[0].blob("raw")?, vec![1_u8, 2_u8]);

        let dup = execute_sqlite(
            &conn,
            "INSERT INTO items (id, label, qty, raw) VALUES ($1, $2, $3, $4)",
            &[
                SqlParam::from("itm_2"),
                SqlParam::from("7707083893"),
                SqlParam::from(9_i64),
                SqlParam::OptText(None),
            ],
        );
        let err = dup.err().ok_or("expected unique constraint failure")?;
        assert_eq!(err.status, 409);
        assert!(!err.detail.contains("7707083893"));
        Ok(())
    }
}
