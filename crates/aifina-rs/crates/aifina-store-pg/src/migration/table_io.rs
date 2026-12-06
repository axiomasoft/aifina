//! Canonical topological table list and parameterized PG 19 / SQLite row I/O helpers
//! used identically by snapshot import and CDC replay (`T07` chunking, `> 2^53` safe i64s).

use serde_json::Value;
use sqlx::{PgConnection, Row};

use crate::migration::digest_verifier::stringify_row_numbers;
use crate::pool_factory::PgStoreError;

/// Topological order for migrating tenant tables (`fin_journal_entry` + `fin_journal_line`
/// before `fin_entry_seal` satisfies both PG `DEFERRABLE INITIALLY DEFERRED` FKs and SQLite's
/// `BEFORE INSERT` balance/line-count seal trigger).
pub const MIGRATION_TABLE_DAG: &[&str] = &[
    "doc_document",
    "doc_line",
    "fin_journal_entry",
    "fin_journal_line",
    "fin_entry_seal",
    "cmd_receipt",
];

pub(super) fn s_opt(row: &Value, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_owned)
}

pub(super) fn s_req(row: &Value, key: &str) -> Result<String, PgStoreError> {
    s_opt(row, key).ok_or_else(|| PgStoreError::Backend(format!("missing text col `{key}`")))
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
    match row.get(key) {
        Some(Value::Bool(b)) => Ok(*b),
        Some(Value::Number(n)) => Ok(n.as_i64().unwrap_or(0) != 0),
        Some(Value::String(s)) => Ok(s == "true" || s == "1"),
        _ => Err(PgStoreError::Backend(format!("missing bool col `{key}`"))),
    }
}

/// Reads all rows of `table_name` for `org_id` from PostgreSQL with `i64`s stringified.
pub async fn read_pg_table_canonical_rows(
    conn: &mut PgConnection,
    org_id: &str,
    table_name: &str,
    bucket_filter: Option<&str>,
) -> Result<Vec<Value>, PgStoreError> {
    let sql = match (table_name, bucket_filter) {
        ("doc_document", None) => {
            "SELECT to_jsonb(t)::text AS j FROM public.doc_document t WHERE t.org_id = $1 ORDER BY t.id ASC"
        }
        ("doc_document", Some(_)) => {
            "SELECT to_jsonb(t)::text AS j FROM public.doc_document t WHERE t.org_id = $1 AND substr(t.id, strpos(t.id, '_') + 1, 6) = $2 ORDER BY t.id ASC"
        }
        ("doc_line", None) => {
            "SELECT to_jsonb(t)::text AS j FROM public.doc_line t WHERE t.org_id = $1 ORDER BY t.id ASC"
        }
        ("doc_line", Some(_)) => {
            "SELECT to_jsonb(t)::text AS j FROM public.doc_line t WHERE t.org_id = $1 AND substr(t.id, strpos(t.id, '_') + 1, 6) = $2 ORDER BY t.id ASC"
        }
        ("fin_entry_seal", None) => {
            "SELECT to_jsonb(t)::text AS j FROM public.fin_entry_seal t WHERE t.org_id = $1 ORDER BY t.entry_id ASC"
        }
        ("fin_entry_seal", Some(_)) => {
            "SELECT to_jsonb(t)::text AS j FROM public.fin_entry_seal t WHERE t.org_id = $1 AND substr(t.entry_id, strpos(t.entry_id, '_') + 1, 6) = $2 ORDER BY t.entry_id ASC"
        }
        ("fin_journal_entry", None) => {
            "SELECT to_jsonb(t)::text AS j FROM public.fin_journal_entry t WHERE t.org_id = $1 ORDER BY t.id ASC"
        }
        ("fin_journal_entry", Some(_)) => {
            "SELECT to_jsonb(t)::text AS j FROM public.fin_journal_entry t WHERE t.org_id = $1 AND substr(t.id, strpos(t.id, '_') + 1, 6) = $2 ORDER BY t.id ASC"
        }
        ("fin_journal_line", None) => {
            "SELECT to_jsonb(t)::text AS j FROM public.fin_journal_line t WHERE t.org_id = $1 ORDER BY t.id ASC"
        }
        ("fin_journal_line", Some(_)) => {
            "SELECT to_jsonb(t)::text AS j FROM public.fin_journal_line t WHERE t.org_id = $1 AND substr(t.id, strpos(t.id, '_') + 1, 6) = $2 ORDER BY t.id ASC"
        }
        ("cmd_receipt", None) => {
            "SELECT to_jsonb(t)::text AS j FROM public.cmd_receipt t WHERE t.org_id = $1 ORDER BY t.id ASC"
        }
        ("cmd_receipt", Some(_)) => {
            "SELECT to_jsonb(t)::text AS j FROM public.cmd_receipt t WHERE t.org_id = $1 AND substr(t.id, strpos(t.id, '_') + 1, 6) = $2 ORDER BY t.id ASC"
        }
        (other, _) => {
            return Err(PgStoreError::Backend(format!(
                "unsupported table `{other}`"
            )));
        }
    };

    let mut q = sqlx::query(sql).bind(org_id);
    if let Some(bk) = bucket_filter {
        q = q.bind(bk);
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
        out.push(stringify_row_numbers(val));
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
    let row = match table_name {
        "doc_document" => {
            sqlx::query("SELECT to_jsonb(t)::text AS j FROM public.doc_document t WHERE org_id = $1 AND id = $2")
                .bind(org_id)
                .bind(s_req(pk, "id")?)
                .fetch_optional(conn)
                .await
        }
        "doc_line" => {
            sqlx::query("SELECT to_jsonb(t)::text AS j FROM public.doc_line t WHERE org_id = $1 AND id = $2")
                .bind(org_id)
                .bind(s_req(pk, "id")?)
                .fetch_optional(conn)
                .await
        }
        "fin_entry_seal" => {
            sqlx::query("SELECT to_jsonb(t)::text AS j FROM public.fin_entry_seal t WHERE org_id = $1 AND entry_id = $2")
                .bind(org_id)
                .bind(s_req(pk, "entry_id")?)
                .fetch_optional(conn)
                .await
        }
        "fin_journal_entry" => {
            sqlx::query("SELECT to_jsonb(t)::text AS j FROM public.fin_journal_entry t WHERE org_id = $1 AND id = $2")
                .bind(org_id)
                .bind(s_req(pk, "id")?)
                .fetch_optional(conn)
                .await
        }
        "fin_journal_line" => {
            sqlx::query("SELECT to_jsonb(t)::text AS j FROM public.fin_journal_line t WHERE org_id = $1 AND id = $2")
                .bind(org_id)
                .bind(s_req(pk, "id")?)
                .fetch_optional(conn)
                .await
        }
        "cmd_receipt" => {
            sqlx::query("SELECT to_jsonb(t)::text AS j FROM public.cmd_receipt t WHERE org_id = $1 AND idempotency_key = $2")
                .bind(org_id)
                .bind(s_req(pk, "idempotency_key")?)
                .fetch_optional(conn)
                .await
        }
        other => return Err(PgStoreError::Backend(format!("unsupported table `{other}`"))),
    }
    .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    row.map(|r| {
        let s: String = r.get("j");
        serde_json::from_str::<Value>(&s)
            .map(stringify_row_numbers)
            .map_err(|e| PgStoreError::Backend(format!("parse row pk json `{table_name}`: {e}")))
    })
    .transpose()
}

/// Applies an idempotent upsert of `row` into PostgreSQL `table_name` (inside scoped `aifina_migrator` TX).
pub async fn upsert_pg_row(
    conn: &mut PgConnection,
    table_name: &str,
    row: &Value,
) -> Result<(), PgStoreError> {
    match table_name {
        "doc_document" => {
            sqlx::query(
                "INSERT INTO public.doc_document
                     (id, org_id, created_at, doc_type, doc_number, doc_date, economic_date,
                      party_id, contract_id, direction_id, status, currency,
                      total_minor, total_tax_minor, tax_calculation_id, origin, ext, posted_at, posted_by)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)
                 ON CONFLICT (org_id, id) DO UPDATE SET
                     doc_type = EXCLUDED.doc_type, doc_number = EXCLUDED.doc_number,
                     doc_date = EXCLUDED.doc_date, economic_date = EXCLUDED.economic_date,
                     party_id = EXCLUDED.party_id, contract_id = EXCLUDED.contract_id,
                     direction_id = EXCLUDED.direction_id, status = EXCLUDED.status,
                     currency = EXCLUDED.currency, total_minor = EXCLUDED.total_minor,
                     total_tax_minor = EXCLUDED.total_tax_minor,
                     tax_calculation_id = EXCLUDED.tax_calculation_id, origin = EXCLUDED.origin,
                     ext = EXCLUDED.ext, posted_at = EXCLUDED.posted_at, posted_by = EXCLUDED.posted_by",
            )
            .bind(s_req(row, "id")?)
            .bind(s_req(row, "org_id")?)
            .bind(i_req(row, "created_at")?)
            .bind(s_req(row, "doc_type")?)
            .bind(s_opt(row, "doc_number"))
            .bind(i_req(row, "doc_date")?)
            .bind(s_req(row, "economic_date")?)
            .bind(s_opt(row, "party_id"))
            .bind(s_opt(row, "contract_id"))
            .bind(s_opt(row, "direction_id"))
            .bind(s_req(row, "status")?)
            .bind(s_req(row, "currency")?)
            .bind(i_req(row, "total_minor")?)
            .bind(i_req(row, "total_tax_minor")?)
            .bind(s_opt(row, "tax_calculation_id"))
            .bind(s_req(row, "origin")?)
            .bind(s_req(row, "ext")?)
            .bind(i_opt(row, "posted_at")?)
            .bind(s_opt(row, "posted_by"))
            .execute(conn)
            .await
        }
        "doc_line" => {
            sqlx::query(
                "INSERT INTO public.doc_line
                     (id, org_id, created_at, document_id, line_no, product_ref, qty_scaled11,
                      price_minor, amount_minor, tax_rule_version_id, tax_amount_minor, ext)
                 VALUES ($1,$2,$3,$4,$5,$6,$7::NUMERIC,$8,$9,$10,$11,$12)
                 ON CONFLICT (org_id, id) DO UPDATE SET
                     line_no = EXCLUDED.line_no, product_ref = EXCLUDED.product_ref,
                     qty_scaled11 = EXCLUDED.qty_scaled11, price_minor = EXCLUDED.price_minor,
                     amount_minor = EXCLUDED.amount_minor, tax_rule_version_id = EXCLUDED.tax_rule_version_id,
                     tax_amount_minor = EXCLUDED.tax_amount_minor, ext = EXCLUDED.ext",
            )
            .bind(s_req(row, "id")?)
            .bind(s_req(row, "org_id")?)
            .bind(i_req(row, "created_at")?)
            .bind(s_req(row, "document_id")?)
            .bind(i_req(row, "line_no")?)
            .bind(s_opt(row, "product_ref"))
            .bind(s_req(row, "qty_scaled11")?)
            .bind(i_req(row, "price_minor")?)
            .bind(i_req(row, "amount_minor")?)
            .bind(s_opt(row, "tax_rule_version_id"))
            .bind(i_req(row, "tax_amount_minor")?)
            .bind(s_req(row, "ext")?)
            .execute(conn)
            .await
        }
        "fin_entry_seal" => {
            sqlx::query(
                "INSERT INTO public.fin_entry_seal (org_id, entry_id, sealed_at, sealed_by)
                 VALUES ($1, $2, $3, $4)
                 ON CONFLICT (org_id, entry_id) DO NOTHING",
            )
            .bind(s_req(row, "org_id")?)
            .bind(s_req(row, "entry_id")?)
            .bind(i_req(row, "sealed_at")?)
            .bind(s_opt(row, "sealed_by").unwrap_or_else(|| "sys:migrator".to_owned()))
            .execute(conn)
            .await
        }
        "fin_journal_entry" => {
            sqlx::query(
                "INSERT INTO public.fin_journal_entry
                     (id, org_id, created_at, seal_entry_id, document_id, book_code, occurred_on,
                      posting_period, posted_at, description, reversal_of_id, entry_kind,
                      is_red_storno, posted_by, functional_currency)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)
                 ON CONFLICT (org_id, id) DO NOTHING",
            )
            .bind(s_req(row, "id")?)
            .bind(s_req(row, "org_id")?)
            .bind(i_req(row, "created_at")?)
            .bind(s_req(row, "seal_entry_id")?)
            .bind(s_opt(row, "document_id"))
            .bind(s_req(row, "book_code")?)
            .bind(s_req(row, "occurred_on")?)
            .bind(s_req(row, "posting_period")?)
            .bind(i_req(row, "posted_at")?)
            .bind(s_req(row, "description")?)
            .bind(s_opt(row, "reversal_of_id"))
            .bind(s_req(row, "entry_kind")?)
            .bind(b_req(row, "is_red_storno")?)
            .bind(s_req(row, "posted_by")?)
            .bind(s_req(row, "functional_currency")?)
            .execute(conn)
            .await
        }
        "fin_journal_line" => {
            sqlx::query(
                "INSERT INTO public.fin_journal_line
                     (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id,
                      amount_minor, currency, base_amount_minor, qty_micro, article_id, direction_id,
                      party_id, storno_of_line_id, is_red_storno, is_sensitive_entry)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18)
                 ON CONFLICT (org_id, id) DO NOTHING",
            )
            .bind(s_req(row, "id")?)
            .bind(s_req(row, "org_id")?)
            .bind(i_req(row, "created_at")?)
            .bind(s_req(row, "entry_id")?)
            .bind(s_req(row, "book_code")?)
            .bind(i_req(row, "line_no")?)
            .bind(s_req(row, "side")?)
            .bind(s_req(row, "account_version_id")?)
            .bind(i_req(row, "amount_minor")?)
            .bind(s_req(row, "currency")?)
            .bind(i_req(row, "base_amount_minor")?)
            .bind(i_req(row, "qty_micro")?)
            .bind(s_opt(row, "article_id"))
            .bind(s_opt(row, "direction_id"))
            .bind(s_opt(row, "party_id"))
            .bind(s_opt(row, "storno_of_line_id"))
            .bind(b_req(row, "is_red_storno")?)
            .bind(b_req(row, "is_sensitive_entry")?)
            .execute(conn)
            .await
        }
        "cmd_receipt" => {
            sqlx::query(
                "INSERT INTO public.cmd_receipt
                     (id, org_id, command_type, idempotency_key, payload_sha256, status,
                      lease_token, lease_until_epoch_secs, status_code, result_json, commit_wal_lsn,
                      created_at, updated_at)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)
                 ON CONFLICT (org_id, idempotency_key) DO UPDATE SET
                     status = EXCLUDED.status, lease_token = EXCLUDED.lease_token,
                     lease_until_epoch_secs = EXCLUDED.lease_until_epoch_secs,
                     status_code = EXCLUDED.status_code, result_json = EXCLUDED.result_json,
                     commit_wal_lsn = EXCLUDED.commit_wal_lsn, updated_at = EXCLUDED.updated_at",
            )
            .bind(s_req(row, "id")?)
            .bind(s_req(row, "org_id")?)
            .bind(s_req(row, "command_type")?)
            .bind(s_req(row, "idempotency_key")?)
            .bind(s_req(row, "payload_sha256")?)
            .bind(s_req(row, "status")?)
            .bind(s_opt(row, "lease_token"))
            .bind(i_opt(row, "lease_until_epoch_secs")?)
            .bind(i_opt(row, "status_code")?)
            .bind(s_opt(row, "result_json"))
            .bind(s_opt(row, "commit_wal_lsn"))
            .bind(i_req(row, "created_at")?)
            .bind(i_req(row, "updated_at")?)
            .execute(conn)
            .await
        }
        other => return Err(PgStoreError::Backend(format!("unsupported table `{other}`"))),
    }
    .map_err(|e| crate::tenant_tx::map_sqlx_error(e, &row_org_hint(row)))?;
    Ok(())
}

fn row_org_hint(row: &Value) -> String {
    row.get("org_id")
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
    match table_name {
        "doc_document" => {
            sqlx::query("DELETE FROM public.doc_document WHERE org_id = $1 AND id = $2")
                .bind(org_id)
                .bind(s_req(pk, "id")?)
                .execute(conn)
                .await
        }
        "doc_line" => {
            sqlx::query("DELETE FROM public.doc_line WHERE org_id = $1 AND id = $2")
                .bind(org_id)
                .bind(s_req(pk, "id")?)
                .execute(conn)
                .await
        }
        "cmd_receipt" => {
            sqlx::query("DELETE FROM public.cmd_receipt WHERE org_id = $1 AND idempotency_key = $2")
                .bind(org_id)
                .bind(s_req(pk, "idempotency_key")?)
                .execute(conn)
                .await
        }
        other => {
            return Err(PgStoreError::Backend(format!(
                "unsupported delete on `{other}`"
            )));
        }
    }
    .map_err(|e| crate::tenant_tx::map_sqlx_error(e, org_id))?;
    Ok(())
}
