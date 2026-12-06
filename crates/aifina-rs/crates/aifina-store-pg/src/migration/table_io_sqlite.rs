//! SQLite `STRICT` target row upsert, pre-image fetch, and delete helpers for `ModeMigration`.

use serde_json::Value;

use crate::migration::table_io::{b_req, i_opt, i_req, s_opt, s_req};
use crate::pool_factory::PgStoreError;

/// Upserts one row into SQLite `table_name` (used by `CLOUD_TO_ONPREM` / target SQLite).
pub fn upsert_sqlite_row(
    conn: &rusqlite::Connection,
    table_name: &str,
    row: &Value,
) -> Result<(), PgStoreError> {
    match table_name {
        "doc_document" => conn.execute(
            "INSERT INTO doc_document
                 (id, org_id, created_at, doc_type, doc_number, doc_date, economic_date,
                  party_id, contract_id, direction_id, status, currency,
                  total_minor, total_tax_minor, tax_calculation_id, origin, ext, posted_at, posted_by)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)
             ON CONFLICT (org_id, id) DO UPDATE SET
                 doc_type=excluded.doc_type, doc_number=excluded.doc_number,
                 status=excluded.status, total_minor=excluded.total_minor,
                 total_tax_minor=excluded.total_tax_minor, ext=excluded.ext,
                 posted_at=excluded.posted_at, posted_by=excluded.posted_by",
            rusqlite::params![
                s_req(row, "id")?, s_req(row, "org_id")?, i_req(row, "created_at")?,
                s_req(row, "doc_type")?, s_opt(row, "doc_number"), i_req(row, "doc_date")?,
                s_req(row, "economic_date")?, s_opt(row, "party_id"), s_opt(row, "contract_id"),
                s_opt(row, "direction_id"), s_req(row, "status")?, s_req(row, "currency")?,
                i_req(row, "total_minor")?, i_req(row, "total_tax_minor")?,
                s_opt(row, "tax_calculation_id"), s_req(row, "origin")?, s_req(row, "ext")?,
                i_opt(row, "posted_at")?, s_opt(row, "posted_by"),
            ],
        ),
        "doc_line" => conn.execute(
            "INSERT INTO doc_line
                 (id, org_id, created_at, document_id, line_no, product_ref, qty_scaled11,
                  price_minor, amount_minor, tax_rule_version_id, tax_amount_minor, ext)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
             ON CONFLICT (org_id, id) DO UPDATE SET
                 price_minor=excluded.price_minor, amount_minor=excluded.amount_minor,
                 tax_amount_minor=excluded.tax_amount_minor, ext=excluded.ext",
            rusqlite::params![
                s_req(row, "id")?, s_req(row, "org_id")?, i_req(row, "created_at")?,
                s_req(row, "document_id")?, i_req(row, "line_no")?, s_opt(row, "product_ref"),
                s_req(row, "qty_scaled11")?, i_req(row, "price_minor")?, i_req(row, "amount_minor")?,
                s_opt(row, "tax_rule_version_id"), i_req(row, "tax_amount_minor")?, s_req(row, "ext")?,
            ],
        ),
        "fin_entry_seal" => conn.execute(
            "INSERT INTO fin_entry_seal (org_id, entry_id, sealed_at, sealed_by) VALUES (?1,?2,?3,?4) ON CONFLICT DO NOTHING",
            rusqlite::params![
                s_req(row, "org_id")?,
                s_req(row, "entry_id")?,
                i_req(row, "sealed_at")?,
                s_opt(row, "sealed_by").unwrap_or_else(|| "sys:migrator".to_owned()),
            ],
        ),
        "fin_journal_entry" => conn.execute(
            "INSERT INTO fin_journal_entry
                 (id, org_id, created_at, seal_entry_id, document_id, book_code, occurred_on,
                  posting_period, posted_at, description, reversal_of_id, entry_kind,
                  is_red_storno, posted_by, functional_currency)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
             ON CONFLICT (org_id, id) DO NOTHING",
            rusqlite::params![
                s_req(row, "id")?, s_req(row, "org_id")?, i_req(row, "created_at")?,
                s_req(row, "seal_entry_id")?, s_opt(row, "document_id"), s_req(row, "book_code")?,
                s_req(row, "occurred_on")?, s_req(row, "posting_period")?, i_req(row, "posted_at")?,
                s_req(row, "description")?, s_opt(row, "reversal_of_id"), s_req(row, "entry_kind")?,
                i64::from(b_req(row, "is_red_storno")?), s_req(row, "posted_by")?,
                s_req(row, "functional_currency")?,
            ],
        ),
        "fin_journal_line" => conn.execute(
            "INSERT INTO fin_journal_line
                 (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id,
                  amount_minor, currency, base_amount_minor, qty_micro, article_id, direction_id,
                  party_id, storno_of_line_id, is_red_storno, is_sensitive_entry)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)
             ON CONFLICT (org_id, id) DO NOTHING",
            rusqlite::params![
                s_req(row, "id")?, s_req(row, "org_id")?, i_req(row, "created_at")?,
                s_req(row, "entry_id")?, s_req(row, "book_code")?, i_req(row, "line_no")?,
                s_req(row, "side")?, s_req(row, "account_version_id")?, i_req(row, "amount_minor")?,
                s_req(row, "currency")?, i_req(row, "base_amount_minor")?, i_req(row, "qty_micro")?,
                s_opt(row, "article_id"), s_opt(row, "direction_id"), s_opt(row, "party_id"),
                s_opt(row, "storno_of_line_id"), i64::from(b_req(row, "is_red_storno")?),
                i64::from(b_req(row, "is_sensitive_entry")?),
            ],
        ),
        "cmd_receipt" => conn.execute(
            "INSERT INTO cmd_receipt
                 (id, org_id, created_at, command_type, idempotency_key, payload_sha256, status,
                  lease_token, lease_until_epoch_secs, status_code, result_json, commit_wal_lsn, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
             ON CONFLICT (org_id, idempotency_key) DO UPDATE SET
                 status=excluded.status, status_code=excluded.status_code,
                 result_json=excluded.result_json, updated_at=excluded.updated_at",
            rusqlite::params![
                s_req(row, "id")?, s_req(row, "org_id")?, i_req(row, "created_at")?,
                s_req(row, "command_type")?, s_req(row, "idempotency_key")?,
                s_req(row, "payload_sha256")?, s_req(row, "status")?, s_opt(row, "lease_token"),
                i_opt(row, "lease_until_epoch_secs")?, i_opt(row, "status_code")?,
                s_opt(row, "result_json"), s_opt(row, "commit_wal_lsn"), i_req(row, "updated_at")?,
            ],
        ),
        other => return Err(PgStoreError::Backend(format!("unsupported SQLite table `{other}`"))),
    }
    .map_err(|e| PgStoreError::Backend(format!("SQLite upsert `{table_name}` failed: {e}")))?;
    Ok(())
}

/// Fetches a single SQLite row by primary key (stringified `i64`s, normalized bools).
pub fn fetch_sqlite_row_by_pk(
    conn: &rusqlite::Connection,
    org_id: &str,
    table_name: &str,
    pk: &Value,
) -> Result<Option<Value>, PgStoreError> {
    let rows = aifina_store_sqlite::migration_cdc::read_sqlite_table_canonical_rows(
        conn, org_id, table_name,
    )
    .map_err(PgStoreError::Backend)?;
    let target = match table_name {
        "fin_entry_seal" => pk.get("entry_id").and_then(Value::as_str),
        "cmd_receipt" => pk.get("idempotency_key").and_then(Value::as_str),
        _ => pk.get("id").and_then(Value::as_str),
    };
    let key_col = match table_name {
        "fin_entry_seal" => "entry_id",
        "cmd_receipt" => "idempotency_key",
        _ => "id",
    };
    Ok(rows
        .into_iter()
        .find(|r| r.get(key_col).and_then(Value::as_str) == target))
}

/// Deletes a single SQLite row by primary key.
pub fn delete_sqlite_row(
    conn: &rusqlite::Connection,
    org_id: &str,
    table_name: &str,
    pk: &Value,
) -> Result<(), PgStoreError> {
    match table_name {
        "doc_document" => conn.execute(
            "DELETE FROM doc_document WHERE org_id = ?1 AND id = ?2",
            rusqlite::params![org_id, s_req(pk, "id")?],
        ),
        "doc_line" => conn.execute(
            "DELETE FROM doc_line WHERE org_id = ?1 AND id = ?2",
            rusqlite::params![org_id, s_req(pk, "id")?],
        ),
        "cmd_receipt" => conn.execute(
            "DELETE FROM cmd_receipt WHERE org_id = ?1 AND idempotency_key = ?2",
            rusqlite::params![org_id, s_req(pk, "idempotency_key")?],
        ),
        other => {
            return Err(PgStoreError::Backend(format!(
                "unsupported SQLite delete `{other}`"
            )));
        }
    }
    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    Ok(())
}
