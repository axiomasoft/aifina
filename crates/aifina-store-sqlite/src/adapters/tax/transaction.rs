//! Immediate transactions already own the file's sole writer reservation.
use std::collections::BTreeMap;
use std::future::{Future, ready};

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::sql::{DualDbSqlTx, SqlParam, SqlRow};
use aifina_tax::{
    adapters::storage::failure,
    ports::{Param, TaxStorePort},
};
use rusqlite::Connection;

use crate::standalone_db_opener::dual_db_sql::{
    decode_sqlite_rows, prepare_sql_params, verify_org_sqlite,
};

pub(crate) struct Transaction<'a>(pub &'a Connection);

impl DualDbSqlTx for Transaction<'_> {
    fn lock_entity(
        &mut self,
        _org_id: &str,
        _key: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        ready(if self.0.is_autocommit() {
            Err(failure("active immediate transaction required"))
        } else {
            Ok(())
        })
    }

    fn query_rows(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> impl Future<Output = Result<Vec<SqlRow>, ProblemDetails>> + Send {
        ready((|| {
            let mut stmt = prepare_sql_params(self.0, sql, &args).map_err(failure)?;
            decode_sqlite_rows(&mut stmt).map_err(failure)
        })())
    }

    fn execute(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> impl Future<Output = Result<u64, ProblemDetails>> + Send {
        ready(
            prepare_sql_params(self.0, sql, &args)
                .and_then(|mut stmt| stmt.raw_execute())
                .map_err(failure)
                .and_then(|n| u64::try_from(n).map_err(failure)),
        )
    }

    fn verify_org(
        &mut self,
        ctx: &TenantCtx,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        ready(verify_org_sqlite(self.0, ctx))
    }
}

impl TaxStorePort for Transaction<'_> {
    const PERIOD_INPUTS: &'static str = aifina_schema_gen::tax_tables::PERIOD_INPUTS;

    fn rows(
        &mut self,
        sql: &str,
        args: Vec<Param>,
    ) -> impl Future<Output = Result<Vec<BTreeMap<String, String>>, ProblemDetails>> + Send {
        ready((|| {
            let mut stmt = prepare_sql_params(self.0, sql, &args).map_err(failure)?;
            let mut rows = stmt.raw_query();
            let mut result = Vec::new();
            while let Some(row) = rows.next().map_err(failure)? {
                let mut fields = BTreeMap::new();
                for (idx, name) in row.as_ref().column_names().enumerate() {
                    if let Some(value) = row.get::<_, Option<String>>(idx).map_err(failure)? {
                        fields.insert(name.to_owned(), value);
                    }
                }
                result.push(fields);
            }
            Ok(result)
        })())
    }

    fn module(
        &mut self,
        org: &str,
        pack: &str,
    ) -> impl Future<Output = Result<Vec<u8>, ProblemDetails>> + Send {
        ready(
            self.0
                .query_row(
                    "SELECT module_bytes FROM tax_pack_install WHERE org_id=?1 AND id=?2",
                    [org, pack],
                    |r| r.get("module_bytes"),
                )
                .map_err(failure),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_bindings_preserve_quoted_dollars_and_argument_order() -> rusqlite::Result<()> {
        let conn = Connection::open_in_memory()?;
        let mut stmt = prepare_sql_params(
            &conn,
            "SELECT $2 || '$1' || $1 || $2 /* $4 */",
            &["a".into(), "b".into()],
        )?;
        assert_eq!(
            stmt.raw_query()
                .next()?
                .ok_or(rusqlite::Error::QueryReturnedNoRows)?
                .get::<_, String>(0)?,
            "b$1ab"
        );
        Ok(())
    }
}
