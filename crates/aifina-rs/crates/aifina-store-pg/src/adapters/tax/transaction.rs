//! Bound statements on the current TenantTx connection.
use aifina_core::ProblemDetails;
use aifina_tax::{
    adapters::storage::failure,
    ports::{Param, TaxStorePort},
};
use sqlx::{Arguments, AssertSqlSafe, Column, PgConnection, Row, postgres::PgArguments};
use std::collections::BTreeMap;

pub(super) struct Transaction<'a>(pub &'a mut PgConnection);
fn bind(params: Vec<Param>) -> Result<PgArguments, ProblemDetails> {
    let mut args = PgArguments::default();
    for p in params {
        match p {
            Param::Text(s) => args.add(s),
            Param::Int(n) => args.add(n),
            Param::Bool(b) => args.add(b),
            Param::Bytes(b) => args.add(b),
            Param::Json(s) => args.add(s),
        }
        .map_err(failure)?;
    }
    Ok(args)
}
impl TaxStorePort for Transaction<'_> {
    const PERIOD_INPUTS: &'static str = aifina_schema_gen::tax_tables::PERIOD_INPUTS;
    async fn execute(&mut self, sql: &str, args: Vec<Param>) -> Result<u64, ProblemDetails> {
        sqlx::query_with(AssertSqlSafe(sql.to_owned()), bind(args)?)
            .execute(&mut *self.0)
            .await
            .map(|r| r.rows_affected())
            .map_err(failure)
    }
    async fn rows(
        &mut self,
        sql: &str,
        args: Vec<Param>,
    ) -> Result<Vec<BTreeMap<String, String>>, ProblemDetails> {
        let rows = sqlx::query_with(AssertSqlSafe(sql.to_owned()), bind(args)?)
            .fetch_all(&mut *self.0)
            .await
            .map_err(failure)?;
        rows.into_iter()
            .map(|row| {
                let mut fields = BTreeMap::new();
                for c in row.columns() {
                    if let Some(s) = row
                        .try_get::<Option<String>, _>(c.name())
                        .map_err(failure)?
                    {
                        fields.insert(c.name().to_owned(), s);
                    }
                }
                Ok(fields)
            })
            .collect()
    }
    async fn module(&mut self, org: &str, pack: &str) -> Result<Vec<u8>, ProblemDetails> {
        sqlx::query_scalar("SELECT module_bytes FROM tax_pack_install WHERE org_id=$1 AND id=$2")
            .bind(org)
            .bind(pack)
            .fetch_one(&mut *self.0)
            .await
            .map_err(failure)
    }
    async fn lock(&mut self, org: &str, key: &str) -> Result<(), ProblemDetails> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1),hashtext($2))")
            .bind(org)
            .bind(key)
            .execute(&mut *self.0)
            .await
            .map_err(failure)?;
        Ok(())
    }
}
