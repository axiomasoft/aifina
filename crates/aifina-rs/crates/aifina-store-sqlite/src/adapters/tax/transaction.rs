//! Immediate transactions already own the file's sole writer reservation.
use aifina_core::ProblemDetails;
use aifina_tax::{
    adapters::storage::failure,
    ports::{Param, TaxStorePort},
};
use rusqlite::{Connection, params_from_iter, types::Value};
use std::{collections::BTreeMap, future::ready};

pub(super) struct Transaction<'a>(pub &'a Connection);
fn bind(params: Vec<Param>) -> impl Iterator<Item = Value> {
    params.into_iter().map(|p| match p {
        Param::Text(s) | Param::Json(s) => Value::Text(s),
        Param::Int(n) => Value::Integer(n),
        Param::Bool(b) => Value::Integer(i64::from(b)),
        Param::Bytes(b) => Value::Blob(b),
    })
}
impl TaxStorePort for Transaction<'_> {
    const PERIOD_INPUTS: &'static str = aifina_schema_gen::tax_tables::PERIOD_INPUTS;
    fn execute(
        &mut self,
        sql: &str,
        args: Vec<Param>,
    ) -> impl Future<Output = Result<u64, ProblemDetails>> + Send {
        ready(
            self.0
                .execute(&sql.replace('$', "?"), params_from_iter(bind(args)))
                .map_err(failure)
                .and_then(|n| u64::try_from(n).map_err(failure)),
        )
    }
    fn rows(
        &mut self,
        sql: &str,
        args: Vec<Param>,
    ) -> impl Future<Output = Result<Vec<BTreeMap<String, String>>, ProblemDetails>> + Send {
        ready((|| {
            let mut stmt = self.0.prepare(&sql.replace('$', "?")).map_err(failure)?;
            let names = stmt.column_names().map(str::to_owned).collect::<Vec<_>>();
            stmt.query_map(params_from_iter(bind(args)), |row| {
                let mut fields = BTreeMap::new();
                for name in &names {
                    if let Some(s) = row.get::<_, Option<String>>(name.as_str())? {
                        fields.insert(name.clone(), s);
                    }
                }
                Ok(fields)
            })
            .map_err(failure)?
            .collect::<Result<_, _>>()
            .map_err(failure)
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
    fn lock(
        &mut self,
        _: &str,
        _: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        ready(if self.0.is_autocommit() {
            Err(failure("active immediate transaction required"))
        } else {
            Ok(())
        })
    }
}
