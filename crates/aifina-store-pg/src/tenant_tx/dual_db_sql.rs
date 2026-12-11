//! [`DualDbSqlTx`] implementation for PostgreSQL 19 [`TenantTx`] and shared SQL helpers.

use std::collections::BTreeMap;

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::db_error::SanitizedDbError;
use aifina_ports::sql::{DualDbSqlTx, SqlCell, SqlParam, SqlRow, VERIFY_ORG_SQL};
use sqlx::{
    Arguments, AssertSqlSafe, Column, PgConnection, Row, TypeInfo, ValueRef,
    postgres::{PgArguments, PgRow},
};

use super::TenantTx;

const LOCK_ENTITY_SQL: &str = "SELECT pg_advisory_xact_lock(hashtext($1), hashtext($2))";

pub(crate) fn bind_sql_params(
    params: Vec<SqlParam>,
) -> Result<PgArguments, sqlx::error::BoxDynError> {
    let mut args = PgArguments::default();
    for p in params {
        match p {
            SqlParam::Text(s) => args.add(s)?,
            SqlParam::OptText(s) => args.add(s)?,
            SqlParam::Int(n) => args.add(n)?,
            SqlParam::OptInt(n) => args.add(n)?,
            SqlParam::Bool(b) => args.add(b)?,
            SqlParam::Bytes(b) => args.add(b)?,
            SqlParam::Json(s) => args.add(s)?,
        }
    }
    Ok(args)
}

pub(crate) fn decode_pg_rows(rows: Vec<PgRow>) -> Result<Vec<SqlRow>, sqlx::Error> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut map = BTreeMap::new();
        for (idx, col) in row.columns().iter().enumerate() {
            if row.try_get_raw(idx)?.is_null() {
                continue;
            }
            let cell = match col.type_info().name() {
                "BOOL" => SqlCell::Bool(row.try_get(idx)?),
                "INT2" => SqlCell::Int(i64::from(row.try_get::<i16, _>(idx)?)),
                "INT4" => SqlCell::Int(i64::from(row.try_get::<i32, _>(idx)?)),
                "INT8" => SqlCell::Int(row.try_get(idx)?),
                "BYTEA" => SqlCell::Blob(row.try_get(idx)?),
                _ => SqlCell::Text(row.try_get(idx)?),
            };
            map.insert(col.name().to_owned(), cell);
        }
        out.push(SqlRow(map));
    }
    Ok(out)
}

pub(crate) fn sanitize_sqlx_error(err: &sqlx::Error, sql: &str) -> SanitizedDbError {
    match err {
        sqlx::Error::Database(db_err) => SanitizedDbError::from_raw_parts(
            db_err.code().as_deref(),
            db_err.constraint(),
            db_err.table(),
            sql,
        ),
        _ => SanitizedDbError::from_raw_parts(None, None, None, sql),
    }
}

pub(crate) async fn lock_entity_pg(
    conn: &mut PgConnection,
    org_id: &str,
    key: &str,
) -> Result<(), ProblemDetails> {
    sqlx::query(LOCK_ENTITY_SQL)
        .bind(org_id)
        .bind(key)
        .execute(conn)
        .await
        .map_err(|e| sanitize_sqlx_error(&e, LOCK_ENTITY_SQL).to_problem_details())?;
    Ok(())
}

pub(crate) async fn execute_pg(
    conn: &mut PgConnection,
    sql: &str,
    args: Vec<SqlParam>,
) -> Result<u64, ProblemDetails> {
    let bound = bind_sql_params(args).map_err(|_| {
        SanitizedDbError::from_raw_parts(None, None, None, sql).to_problem_details()
    })?;
    sqlx::query_with(AssertSqlSafe(sql.to_owned()), bound)
        .execute(conn)
        .await
        .map(|r| r.rows_affected())
        .map_err(|e| sanitize_sqlx_error(&e, sql).to_problem_details())
}

pub(crate) async fn query_rows_pg(
    conn: &mut PgConnection,
    sql: &str,
    args: Vec<SqlParam>,
) -> Result<Vec<SqlRow>, ProblemDetails> {
    let bound = bind_sql_params(args).map_err(|_| {
        SanitizedDbError::from_raw_parts(None, None, None, sql).to_problem_details()
    })?;
    let rows = sqlx::query_with(AssertSqlSafe(sql.to_owned()), bound)
        .fetch_all(conn)
        .await
        .map_err(|e| sanitize_sqlx_error(&e, sql).to_problem_details())?;
    decode_pg_rows(rows).map_err(|e| sanitize_sqlx_error(&e, sql).to_problem_details())
}

pub(crate) async fn verify_org_pg(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
) -> Result<(), ProblemDetails> {
    let rows = query_rows_pg(
        conn,
        VERIFY_ORG_SQL,
        vec![ctx.org_id.as_str().into(), ctx.tenant_id.as_str().into()],
    )
    .await
    .map_err(|_| {
        ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "organization outside verified tenant",
        )
        .with_status(403)
    })?;
    if rows.len() == 1 {
        Ok(())
    } else {
        Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "organization outside verified tenant",
        )
        .with_status(403))
    }
}

impl DualDbSqlTx for TenantTx<'_> {
    async fn lock_entity(&mut self, org_id: &str, key: &str) -> Result<(), ProblemDetails> {
        lock_entity_pg(self.conn(), org_id, key).await
    }

    async fn query_rows(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        query_rows_pg(self.conn(), sql, args).await
    }

    async fn execute(&mut self, sql: &str, args: Vec<SqlParam>) -> Result<u64, ProblemDetails> {
        execute_pg(self.conn(), sql, args).await
    }

    async fn verify_org(&mut self, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        verify_org_pg(self.conn(), ctx).await
    }
}
