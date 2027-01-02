//! Canonical schema-driven topological table catalog covering 100% of tenant-scoped
//! and shared-nullable-org tables (`aifina-schema-gen` + operational data-plane tables)
//! and parameterized PG 19 row I/O helpers (`T07` chunking, `> 2^53` safe i64s).

mod catalog;
mod dag;
mod operational_tables;
mod upsert;

pub use catalog::MIGRATION_TABLE_DAG;
pub(crate) use catalog::{ColBindType, bucket_column, table_meta};

use serde_json::Value;
use sqlx::{AssertSqlSafe, PgConnection, Row};

use crate::migration::digest_verifier::stringify_row_numbers;
use crate::pool_factory::PgStoreError;

pub(super) fn s_opt(row: &Value, key: &str) -> Option<String> {
    match row.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        Some(other) => Some(other.to_string()),
    }
}

pub(super) fn s_req(row: &Value, key: &str) -> Result<String, PgStoreError> {
    s_opt(row, key).ok_or_else(|| PgStoreError::Backend(format!("missing text col `{key}`")))
}

pub(super) fn binary_value(
    row: &Value,
    key: &str,
    nullable: bool,
) -> Result<Option<Vec<u8>>, PgStoreError> {
    match row.get(key) {
        None | Some(Value::Null) if nullable => Ok(None),
        Some(Value::String(s)) if s.starts_with(r"\x") => hex::decode(&s[2..])
            .map(Some)
            .map_err(|e| PgStoreError::Backend(format!("invalid binary column {key}: {e}"))),
        _ => Err(PgStoreError::Backend(format!(
            "invalid binary column {key}"
        ))),
    }
}

pub(super) fn i_req(row: &Value, key: &str) -> Result<i64, PgStoreError> {
    match row.get(key) {
        Some(Value::String(s)) => s
            .parse::<i64>()
            .map_err(|e| PgStoreError::Backend(format!("bad i64 string `{key}`={s}: {e}"))),
        Some(Value::Number(n)) => n
            .as_i64()
            .ok_or_else(|| PgStoreError::Backend(format!("bad i64 number `{key}`"))),
        _ => Err(PgStoreError::Backend(format!("missing i64 col `{key}`"))),
    }
}

pub(super) fn i_opt(row: &Value, key: &str) -> Result<Option<i64>, PgStoreError> {
    match row.get(key) {
        None | Some(Value::Null) => Ok(None),
        _ => i_req(row, key).map(Some),
    }
}

pub(super) fn b_req(row: &Value, key: &str) -> Result<bool, PgStoreError> {
    let value = match row.get(key) {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::Number(n)) => match n.as_i64() {
            Some(0) => Some(false),
            Some(1) => Some(true),
            _ => None,
        },
        Some(Value::String(s)) => match s.as_str() {
            "false" | "0" => Some(false),
            "true" | "1" => Some(true),
            _ => None,
        },
        _ => None,
    };
    value.ok_or_else(|| PgStoreError::Backend(format!("invalid or missing boolean column `{key}`")))
}

pub(super) fn b_opt(row: &Value, key: &str) -> Result<Option<bool>, PgStoreError> {
    match row.get(key) {
        None | Some(Value::Null) => Ok(None),
        _ => b_req(row, key).map(Some),
    }
}

pub(super) fn portable_row(
    table: &str,
    mut value: Value,
    sqlite_text: bool,
) -> Result<Value, PgStoreError> {
    aifina_store_sqlite::migration_cdc::canonical_json_columns(table, &mut value, sqlite_text)
        .map_err(PgStoreError::Backend)?;
    Ok(stringify_row_numbers(value))
}
pub(super) fn parse_portable_row(
    table: &str,
    raw: &str,
    sqlite_text: bool,
) -> Result<Value, PgStoreError> {
    portable_row(
        table,
        serde_json::from_str(raw).map_err(|e| PgStoreError::Backend(format!("{table}: {e}")))?,
        sqlite_text,
    )
}

/// Reads all rows of `table_name` for `org_id` from PostgreSQL with `i64`s stringified.
pub async fn read_pg_table_canonical_rows(
    conn: &mut PgConnection,
    org_id: &str,
    table_name: &str,
    bucket_filter: Option<&str>,
) -> Result<Vec<Value>, PgStoreError> {
    let bucket = bucket_filter.map(str::to_owned);
    read_pg_table_rows(
        conn,
        org_id,
        table_name,
        bucket.as_ref().map(std::slice::from_ref),
    )
    .await
}

pub(super) async fn read_pg_table_rows(
    conn: &mut PgConnection,
    org_id: &str,
    table_name: &str,
    buckets: Option<&[String]>,
) -> Result<Vec<Value>, PgStoreError> {
    let meta = table_meta(table_name)?;
    let order_csv = meta
        .pk_cols
        .iter()
        .map(|c| format!("t.{c} ASC"))
        .collect::<Vec<_>>()
        .join(", ");
    let proj = if meta.name == "core_organization" {
        "(to_jsonb(t) - 'placement_epoch' - 'write_fence_state')::text AS j"
    } else {
        "to_jsonb(t)::text AS j"
    };
    let sql = match buckets {
        None => format!(
            "SELECT {proj} FROM public.{} t WHERE t.{} = $1 ORDER BY {order_csv}",
            meta.name, meta.org_col
        ),
        Some(_) => format!(
            "SELECT {proj} FROM public.{} t \
             WHERE t.{} = $1 AND COALESCE(substr(t.{}, strpos(t.{}, '_') + 1, 6), '000000') \
             = ANY($2::text[]) ORDER BY {order_csv}",
            meta.name, meta.org_col, meta.bucket_col, meta.bucket_col
        ),
    };

    let mut q = sqlx::query(AssertSqlSafe(sql)).bind(org_id);
    if let Some(keys) = buckets {
        q = q.bind(keys);
    }
    let rows = q
        .fetch_all(conn)
        .await
        .map_err(|e| PgStoreError::Backend(format!("read_pg_table `{table_name}` failed: {e}")))?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let j_str: String = r.get("j");
        let val: Value = serde_json::from_str(&j_str)
            .map_err(|e| PgStoreError::Backend(format!("parse row json `{table_name}`: {e}")))?;
        out.push(portable_row(table_name, val, false)?);
    }
    Ok(out)
}

/// Fetches one PG pre-image row by primary key (if present), stringified for `hash_canonical_row_blake3`.
pub async fn fetch_pg_row_by_pk(
    conn: &mut PgConnection,
    org_id: &str,
    table_name: &str,
    pk: &Value,
) -> Result<Option<Value>, PgStoreError> {
    let meta = table_meta(table_name)?;
    let mut clauses = vec![format!("t.{} = $1", meta.org_col)];
    let mut bind_vals = Vec::new();
    let mut idx = 2usize;
    for pk_col in &meta.pk_cols {
        if pk_col == &meta.org_col {
            continue;
        }
        let cast = meta.key_cast(pk_col);
        clauses.push(format!("t.{pk_col} = ${idx}{cast}"));
        bind_vals.push(s_req(pk, pk_col)?);
        idx += 1;
    }
    let proj = if meta.name == "core_organization" {
        "(to_jsonb(t) - 'placement_epoch' - 'write_fence_state')::text AS j"
    } else {
        "to_jsonb(t)::text AS j"
    };
    let sql = format!(
        "SELECT {proj} FROM public.{} t WHERE {}",
        meta.name,
        clauses.join(" AND ")
    );
    let mut q = sqlx::query(AssertSqlSafe(sql)).bind(org_id);
    for v in &bind_vals {
        q = q.bind(v);
    }
    let row = q
        .fetch_optional(conn)
        .await
        .map_err(|e| PgStoreError::Backend(format!("fetch_pg_row_by_pk `{table_name}`: {e}")))?;

    row.map(|r| {
        let s: String = r.get("j");
        parse_portable_row(table_name, &s, false)
    })
    .transpose()
}

/// Applies an idempotent upsert of `row` into PostgreSQL `table_name` (inside scoped `aifina_migrator` TX).
pub async fn upsert_pg_row(
    conn: &mut PgConnection,
    table_name: &str,
    row: &Value,
) -> Result<(), PgStoreError> {
    let meta = table_meta(table_name)?;
    let mut q = sqlx::query(AssertSqlSafe(meta.pg_upsert()));
    for col in &meta.columns {
        match col.ty {
            ColBindType::Bytea | ColBindType::ByteaAsSqliteText => {
                q = q.bind(binary_value(row, &col.name, col.nullable)?);
            }
            ColBindType::BigInt => {
                if col.nullable {
                    q = q.bind(i_opt(row, &col.name)?);
                } else {
                    q = q.bind(i_req(row, &col.name)?);
                }
            }
            ColBindType::Bool => {
                if col.nullable {
                    q = q.bind(b_opt(row, &col.name)?);
                } else {
                    q = q.bind(b_req(row, &col.name)?);
                }
            }
            ColBindType::Text
            | ColBindType::Json
            | ColBindType::Numeric
            | ColBindType::Timestamptz
            | ColBindType::Xid8 => {
                if col.nullable {
                    q = q.bind(s_opt(row, &col.name));
                } else if col.name == "sealed_by" {
                    q = q.bind(s_opt(row, &col.name).unwrap_or_else(|| "sys:migrator".to_owned()));
                } else if col.name == "tx_xid" {
                    q = q.bind(s_opt(row, &col.name).unwrap_or_else(|| "0".to_owned()));
                } else {
                    q = q.bind(s_req(row, &col.name)?);
                }
            }
        }
    }

    let result = q
        .execute(conn)
        .await
        .map_err(|e| crate::tenant_tx::map_sqlx_error(e, &row_org_hint(row)))?;
    if !meta.append_only_do_nothing && result.rows_affected() != 1 {
        return Err(PgStoreError::CutoverAborted(format!(
            "conflicting replay key in {table_name}"
        )));
    }
    Ok(())
}

fn row_org_hint(row: &Value) -> String {
    row.get("org_id")
        .or_else(|| row.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("unknown_org")
        .to_owned()
}

/// Deletes one row by primary key in PostgreSQL.
pub async fn delete_pg_row(
    conn: &mut PgConnection,
    org_id: &str,
    table_name: &str,
    pk: &Value,
) -> Result<(), PgStoreError> {
    let meta = table_meta(table_name)?;
    let mut clauses = vec![format!("{} = $1", meta.org_col)];
    let mut bind_vals = Vec::new();
    let mut idx = 2usize;
    for pk_col in &meta.pk_cols {
        if pk_col == &meta.org_col {
            continue;
        }
        let cast = meta.key_cast(pk_col);
        clauses.push(format!("{pk_col} = ${idx}{cast}"));
        bind_vals.push(s_req(pk, pk_col)?);
        idx += 1;
    }
    let sql = format!(
        "DELETE FROM public.{} WHERE {}",
        meta.name,
        clauses.join(" AND ")
    );
    let mut q = sqlx::query(AssertSqlSafe(sql)).bind(org_id);
    for v in &bind_vals {
        q = q.bind(v);
    }
    q.execute(conn)
        .await
        .map_err(|e| crate::tenant_tx::map_sqlx_error(e, org_id))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use aifina_schema_gen::{baseline_table_specs, compile_all_sqlite_migration};

    use super::{MIGRATION_TABLE_DAG, PgStoreError, b_opt, b_req, table_meta};
    use serde_json::{Value, json};

    #[test]
    fn snapshot_boolean_binding_rejects_noncanonical_values() -> Result<(), PgStoreError> {
        for value in [json!(false), json!(0), json!("0"), json!("false")] {
            assert!(!b_req(&json!({"flag": value}), "flag")?);
        }
        for value in [json!(true), json!(1), json!("1"), json!("true")] {
            assert!(b_req(&json!({"flag": value}), "flag")?);
        }
        let fraction: Value =
            serde_json::from_str("0.5").map_err(|e| PgStoreError::Backend(e.to_string()))?;
        for value in [
            json!(-1),
            json!(2),
            fraction,
            json!("yes"),
            json!(""),
            json!([]),
        ] {
            assert!(b_opt(&json!({"flag": value}), "flag").is_err());
        }
        assert!(b_req(&json!({"flag": null}), "flag").is_err());
        assert_eq!(b_opt(&json!({"flag": null}), "flag")?, None);
        Ok(())
    }

    #[test]
    fn migration_dag_covers_every_baseline_tenant_and_shared_table() {
        let mut dag_set: BTreeSet<&str> = MIGRATION_TABLE_DAG.iter().copied().collect();
        assert_eq!(
            dag_set.len(),
            MIGRATION_TABLE_DAG.len(),
            "duplicate migration table"
        );
        for spec in baseline_table_specs() {
            if spec.dialect_scope == aifina_schema_gen::DialectScope::DualDb
                && !spec.rls.tenant_account_scoped
                && (spec.rls.tenant_scoped || spec.rls.shared_nullable_org)
            {
                assert!(
                    dag_set.remove(spec.name),
                    "baseline table `{}` missing from MIGRATION_TABLE_DAG",
                    spec.name
                );
                let meta = table_meta(spec.name).expect("catalog metadata");
                assert!(
                    spec.columns.iter().any(|col| col.name == meta.bucket_col),
                    "{} has no bucket column {}",
                    spec.name,
                    meta.bucket_col
                );
            } else {
                assert!(
                    !dag_set.contains(spec.name),
                    "non-org-migration table {}",
                    spec.name
                );
            }
        }
        let sdk = aifina_schema_gen::sdk_domain_tables::SDK_TENANT_TABLES;
        assert_eq!(sdk.len(), 29);
        for &name in sdk {
            assert!(dag_set.remove(name), "missing {name}");
            let meta = table_meta(name).expect("SDK metadata");
            assert!(meta.columns.iter().any(|c| c.name == meta.bucket_col));
            assert!(!meta.pk_cols.is_empty());
        }
        for op_tbl in ["sys_outbox", "sys_external_effect_intent", "custody_blob"] {
            assert!(dag_set.remove(op_tbl), "missing `{op_tbl}`");
            assert!(table_meta(op_tbl).is_ok());
        }
        assert!(
            dag_set.is_empty(),
            "unexpected migration tables: {dag_set:?}"
        );
    }

    #[test]
    fn migration_dag_respects_foreign_keys_and_replay_guards()
    -> Result<(), Box<dyn std::error::Error>> {
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(&compile_all_sqlite_migration(&baseline_table_specs())?)?;
        db.execute_batch(aifina_store_sqlite::sdk_adapters::SDK_SQLITE_STRICT_SCHEMA_SQL)?;
        let rank: BTreeMap<_, _> = MIGRATION_TABLE_DAG.iter().copied().zip(0..).collect();
        let mut stmt = db.prepare(
            r#"SELECT DISTINCT t.name, fk."table" FROM sqlite_schema t, pragma_foreign_key_list(t.name) fk
               WHERE t.type = 'table' AND t.name <> fk."table""#,
        )?;
        let edges = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for edge in edges {
            let (child, parent) = edge?;
            if let (Some(c), Some(p)) = (rank.get(child.as_str()), rank.get(parent.as_str())) {
                // These two commit-time FKs point back from a header to its completed contents.
                let deferred = matches!(
                    (child.as_str(), parent.as_str()),
                    ("fin_journal_entry", "fin_entry_seal")
                        | ("fin_settlement_batch", "fin_settlement_leg")
                );
                assert_eq!(
                    p > c,
                    deferred,
                    "replay order for {child} referencing {parent}"
                );
            }
        }
        // SQLite checks journal contents on seal and rejects payroll postings to closed periods.
        for (before, after) in [
            ("sdk_documents", "sdk_journal_entries"),
            ("sdk_journal_entries", "sdk_journal_legs"),
            ("sdk_documents", "sdk_accum_movements"),
            ("sdk_outbox", "sdk_event_inbox"),
            ("fin_journal_line", "fin_entry_seal"),
            ("fin_journal_corr_pair", "fin_entry_seal"),
            ("pay_calc_register", "fin_period_lock"),
        ] {
            assert!(rank[before] < rank[after], "{before} must precede {after}");
        }
        Ok(())
    }
}
