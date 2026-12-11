//! Narrow parameterized commands and named row decoding.
use crate::ports::{Param, TaxStorePort};
use aifina_core::ProblemDetails;
use std::collections::BTreeMap;

/// Storage failure translated to the same status on both hosts.
pub fn failure(detail: impl ToString) -> ProblemDetails {
    let s = detail.to_string();
    let (code, status) = if s.contains("period_locked") {
        ("aifina.tax.period_locked", 409)
    } else if s.contains("UNIQUE") || s.contains("duplicate key") {
        ("aifina.tax.conflict", 409)
    } else {
        ("aifina.tax.storage_error", 500)
    };
    ProblemDetails::from_code(code, s).with_status(status)
}
pub(super) fn missing(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_context", detail.to_string()).with_status(422)
}
pub(super) type Row = BTreeMap<String, String>;
pub(super) fn field<'a>(row: &'a Row, key: &str) -> Result<&'a str, ProblemDetails> {
    row.get(key).map(String::as_str).ok_or_else(|| missing(key))
}
pub(super) fn amount(row: &Row, key: &str) -> Result<i64, ProblemDetails> {
    field(row, key)?.parse().map_err(missing)
}
pub(super) async fn one(
    db: &mut impl TaxStorePort,
    sql: &str,
    args: Vec<Param>,
) -> Result<Row, ProblemDetails> {
    let mut rows = db.rows(sql, args).await?;
    if rows.len() != 1 {
        return Err(missing("expected one scoped tax record"));
    }
    rows.pop().ok_or_else(|| missing("record absent"))
}
fn insert_sql(db: &impl TaxStorePort, table: &str, fields: &[(&str, Param)]) -> String {
    let names = fields
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(",");
    let params = fields
        .iter()
        .enumerate()
        .map(|(i, (_, value))| {
            let n = i + 1;
            if matches!(value, Param::Json(_)) {
                db.json_value_sql(n)
            } else {
                format!("${n}")
            }
        })
        .collect::<Vec<_>>()
        .join(",");
    format!("INSERT INTO {table} ({names}) VALUES ({params})")
}

/// The column names and table are constants supplied by the adapter. Values are always bound.
pub(super) async fn insert(
    db: &mut impl TaxStorePort,
    table: &'static str,
    fields: Vec<(&'static str, Param)>,
) -> Result<(), ProblemDetails> {
    let sql = insert_sql(db, table, &fields);
    db.execute(&sql, fields.into_iter().map(|(_, v)| v).collect())
        .await?;
    Ok(())
}

#[cfg(test)]
mod json_insert_tests {
    use super::insert_sql;
    use crate::ports::{Param, TaxStorePort};
    use aifina_core::{ProblemDetails, TenantCtx};
    use aifina_ports::sql::{DualDbSqlTx, SqlParam, SqlRow};
    use std::future::{Future, ready};

    struct PgJson;

    impl DualDbSqlTx for PgJson {
        fn lock_entity(
            &mut self,
            _: &str,
            _: &str,
        ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
            ready(Ok(()))
        }
        fn query_rows(
            &mut self,
            _: &str,
            _: Vec<SqlParam>,
        ) -> impl Future<Output = Result<Vec<SqlRow>, ProblemDetails>> + Send {
            ready(Ok(Vec::new()))
        }
        fn execute(
            &mut self,
            _: &str,
            _: Vec<Param>,
        ) -> impl Future<Output = Result<u64, ProblemDetails>> + Send {
            ready(Ok(1))
        }
        fn verify_org(
            &mut self,
            _: &TenantCtx,
        ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
            ready(Ok(()))
        }
    }

    impl TaxStorePort for PgJson {
        const PERIOD_INPUTS: &'static str = "";
        fn rows(
            &mut self,
            _: &str,
            _: Vec<Param>,
        ) -> impl Future<
            Output = Result<Vec<std::collections::BTreeMap<String, String>>, ProblemDetails>,
        > + Send {
            ready(Ok(Vec::new()))
        }
        fn module(
            &mut self,
            _: &str,
            _: &str,
        ) -> impl Future<Output = Result<Vec<u8>, ProblemDetails>> + Send {
            ready(Ok(Vec::new()))
        }
        fn json_value_sql(&self, index: usize) -> String {
            format!("CAST(${index} AS jsonb)")
        }
    }

    struct SqliteJson;

    impl DualDbSqlTx for SqliteJson {
        fn lock_entity(
            &mut self,
            _: &str,
            _: &str,
        ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
            ready(Ok(()))
        }
        fn query_rows(
            &mut self,
            _: &str,
            _: Vec<SqlParam>,
        ) -> impl Future<Output = Result<Vec<SqlRow>, ProblemDetails>> + Send {
            ready(Ok(Vec::new()))
        }
        fn execute(
            &mut self,
            _: &str,
            _: Vec<Param>,
        ) -> impl Future<Output = Result<u64, ProblemDetails>> + Send {
            ready(Ok(1))
        }
        fn verify_org(
            &mut self,
            _: &TenantCtx,
        ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
            ready(Ok(()))
        }
    }

    impl TaxStorePort for SqliteJson {
        const PERIOD_INPUTS: &'static str = "";
        fn rows(
            &mut self,
            _: &str,
            _: Vec<Param>,
        ) -> impl Future<
            Output = Result<Vec<std::collections::BTreeMap<String, String>>, ProblemDetails>,
        > + Send {
            ready(Ok(Vec::new()))
        }
        fn module(
            &mut self,
            _: &str,
            _: &str,
        ) -> impl Future<Output = Result<Vec<u8>, ProblemDetails>> + Send {
            ready(Ok(Vec::new()))
        }
    }

    #[test]
    fn insert_uses_the_port_json_expression() {
        let fields = [
            ("org_id", Param::Text("org".into())),
            ("metadata_json", Param::Json("{}".into())),
        ];
        assert_eq!(
            insert_sql(&PgJson, "tax_event", &fields),
            "INSERT INTO tax_event (org_id,metadata_json) VALUES ($1,CAST($2 AS jsonb))"
        );
        assert_eq!(
            insert_sql(&SqliteJson, "tax_event", &fields),
            "INSERT INTO tax_event (org_id,metadata_json) VALUES ($1,json(CAST($2 AS TEXT)))"
        );
    }
}
