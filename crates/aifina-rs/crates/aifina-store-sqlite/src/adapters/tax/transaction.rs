//! Immediate transactions already own the file's sole writer reservation.
use aifina_core::ProblemDetails;
use aifina_tax::{
    adapters::storage::failure,
    ports::{Param, TaxStorePort},
};
use rusqlite::{Connection, Statement};
use std::{collections::BTreeMap, future::ready};

pub(crate) struct Transaction<'a>(pub &'a Connection);
// Use SQLite's parsed parameter names: $2 may precede $1 and either may recur.
// The SQL itself (including quoted strings and JSON paths) stays byte-for-byte intact.
fn prepare<'a>(conn: &'a Connection, sql: &str, args: &[Param]) -> rusqlite::Result<Statement<'a>> {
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
            Param::Text(s) | Param::Json(s) => stmt.raw_bind_parameter(slot, s)?,
            Param::Int(n) => stmt.raw_bind_parameter(slot, n)?,
            Param::Bool(b) => stmt.raw_bind_parameter(slot, b)?,
            Param::Bytes(b) => stmt.raw_bind_parameter(slot, b)?,
        }
    }
    if required != args.len() {
        return Err(rusqlite::Error::InvalidParameterCount(args.len(), required));
    }
    Ok(stmt)
}

impl TaxStorePort for Transaction<'_> {
    const PERIOD_INPUTS: &'static str = aifina_schema_gen::tax_tables::PERIOD_INPUTS;
    fn execute(
        &mut self,
        sql: &str,
        args: Vec<Param>,
    ) -> impl Future<Output = Result<u64, ProblemDetails>> + Send {
        ready(
            prepare(self.0, sql, &args)
                .and_then(|mut stmt| stmt.raw_execute())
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
            let mut stmt = prepare(self.0, sql, &args).map_err(failure)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_bindings_preserve_quoted_dollars_and_argument_order() -> rusqlite::Result<()> {
        let conn = Connection::open_in_memory()?;
        let mut stmt = prepare(
            &conn,
            "SELECT $2 || '$1' || $1 || $2 /* $4 */",
            &["a".into(), "b".into()],
        )?;
        assert_eq!(
            stmt.raw_query()
                .next()?
                .expect("one row")
                .get::<_, String>(0)?,
            "b$1ab"
        );
        Ok(())
    }
}
