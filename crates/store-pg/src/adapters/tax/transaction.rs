//! Bound statements on the current TenantTx connection.
use std::collections::BTreeMap;

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::sql::{DualDbSqlTx, SqlParam, SqlRow};
use aifina_tax::{
    adapters::storage::failure,
    ports::{Param, TaxStorePort},
};
use sqlx::{AssertSqlSafe, Column, PgConnection, Row};

use crate::tenant_tx::dual_db_sql::{bind_sql_params, decode_pg_rows, verify_org_pg};

pub(crate) fn pg_json_value_sql(index: usize) -> String {
    format!("CAST(${index} AS jsonb)")
}

/// PostgreSQL transaction wrapper implementing dual-DB SQL and tax storage ports.
pub struct Transaction<'a>(pub &'a mut PgConnection);

impl DualDbSqlTx for Transaction<'_> {
    async fn lock_entity(&mut self, org_id: &str, key: &str) -> Result<(), ProblemDetails> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1),hashtext($2))")
            .bind(org_id)
            .bind(key)
            .execute(&mut *self.0)
            .await
            .map_err(failure)?;
        Ok(())
    }

    async fn query_rows(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        let bound = bind_sql_params(args).map_err(failure)?;
        let rows = sqlx::query_with(AssertSqlSafe(sql.to_owned()), bound)
            .fetch_all(&mut *self.0)
            .await
            .map_err(failure)?;
        decode_pg_rows(rows).map_err(failure)
    }

    async fn execute(&mut self, sql: &str, args: Vec<SqlParam>) -> Result<u64, ProblemDetails> {
        let bound = bind_sql_params(args).map_err(failure)?;
        sqlx::query_with(AssertSqlSafe(sql.to_owned()), bound)
            .execute(&mut *self.0)
            .await
            .map(|r| r.rows_affected())
            .map_err(failure)
    }

    async fn verify_org(&mut self, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        verify_org_pg(self.0, ctx).await
    }
}

impl TaxStorePort for Transaction<'_> {
    const PERIOD_INPUTS: &'static str = aifina_schema_gen::tax_tables::PERIOD_INPUTS;

    fn json_value_sql(&self, index: usize) -> String {
        pg_json_value_sql(index)
    }

    async fn rows(
        &mut self,
        sql: &str,
        args: Vec<Param>,
    ) -> Result<Vec<BTreeMap<String, String>>, ProblemDetails> {
        // FOR SHARE also applies the UPDATE policy, which admits only register
        // periods. Serialize the statutory read with transition_book_period,
        // then read in a fresh statement snapshot. Bank rows still use FOR SHARE.
        const PERIOD: &str =
            include_str!("../../../../store-sqlite/sql/finbridge/posting_period.sql");
        let sql = if sql.strip_suffix(" FOR SHARE OF l") == Some(PERIOD) {
            let [_, Param::Text(org), Param::Text(month)] = args.as_slice() else {
                return Err(failure("invalid posting period parameters"));
            };
            let book = aifina_ledger::domain::coa::BookScope::Rsbu.as_str();
            sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended($1,0))")
                .bind(format!("{org}:period:{book}:{month}"))
                .execute(&mut *self.0)
                .await
                .map_err(failure)?;
            PERIOD
        } else {
            sql
        };
        let bound = bind_sql_params(args).map_err(failure)?;
        let rows = sqlx::query_with(AssertSqlSafe(sql.to_owned()), bound)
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
}

#[cfg(test)]
mod tests {
    use super::pg_json_value_sql;

    #[test]
    fn pg_tax_json_value_is_a_jsonb_cast() {
        assert_eq!(pg_json_value_sql(2), "CAST($2 AS jsonb)");
    }
}
