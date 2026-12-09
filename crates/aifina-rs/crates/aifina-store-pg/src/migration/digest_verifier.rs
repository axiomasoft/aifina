//! Two-phase ULID-bucket Merkle `BLAKE3` + RFC 8785 JCS (`> 2^53` safe) verifier,
//! incremental XOR table digest (`H_table`), ledger balance/seal checks, and FK checks.

use std::collections::BTreeMap;

use serde_json::Value;
use sqlx::{PgConnection, Row};

use crate::pool_factory::PgStoreError;

/// Canonicalizes a row via RFC 8785 JCS (`serde_json_canonicalizer =0.4.1`) and hashes with `BLAKE3`.
///
/// Rejects ANY raw `Value::Number` fail-closed: all `i64` fields must be stringified before hashing
/// so IEEE-754 `f64` formatting never corrupts `|v| > 2^53 - 1`.
pub fn hash_canonical_row_blake3(
    table_name: &str,
    row_with_stringified_i64: &Value,
) -> Result<[u8; 32], String> {
    fn reject_numbers(v: &Value) -> Result<(), String> {
        match v {
            Value::Number(n) => Err(format!(
                "raw JSON number `{n}` forbidden: stringify i64 before JCS"
            )),
            Value::Array(a) => a.iter().try_for_each(reject_numbers),
            Value::Object(o) => o.values().try_for_each(reject_numbers),
            _ => Ok(()),
        }
    }
    reject_numbers(row_with_stringified_i64)?;
    let jcs_bytes = serde_json_canonicalizer::to_vec(row_with_stringified_i64)
        .map_err(|e| format!("JCS canonicalization failed: {e}"))?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"aifina:jcs-v1:");
    hasher.update(table_name.as_bytes());
    hasher.update(b"\0");
    hasher.update(&jcs_bytes);
    Ok(*hasher.finalize().as_bytes())
}

/// Recursively converts all `Value::Number` nodes into `Value::String` so `to_jsonb` / SQLite JSON
/// integers (`|v| > 2^53 - 1`) canonicalize losslessly via [`hash_canonical_row_blake3`].
#[must_use]
pub fn stringify_row_numbers(v: Value) -> Value {
    match v {
        Value::Number(n) => Value::String(n.to_string()),
        Value::Array(arr) => Value::Array(arr.into_iter().map(stringify_row_numbers).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, val)| (k, stringify_row_numbers(val)))
                .collect(),
        ),
        other => other,
    }
}

/// Deterministic ULID bucket key: first 6 chars of the ULID suffix after `'_'`
/// (handles both 3-letter and 4-letter prefixes identically across PG and SQLite).
#[must_use]
pub fn ulid_bucket_key(prefixed_ulid: &str) -> &str {
    let suffix = prefixed_ulid
        .split_once('_')
        .map_or(prefixed_ulid, |(_, u)| u);
    let end = suffix.len().min(6);
    &suffix[..end]
}

/// Extracts the canonical bucket key from a row JSON object.
#[must_use]
pub fn row_bucket_key(table_name: &str, row: &Value) -> String {
    let id_str = match table_name {
        "fin_entry_seal"
        | "fin_soft_post_admission"
        | "rpt_rollup_account_day"
        | "rpt_rollup_analytic_month"
        | "rpt_turnover_bucket"
        | "rpt_rollup_corr_month" => row.get("entry_id").and_then(Value::as_str),
        "fin_journal_sequence" => row.get("org_id").and_then(Value::as_str),
        "fin_group_anchor" => row.get("posting_group_id").and_then(Value::as_str),
        "fin_period_lock" | "fin_tax_period_lock" => row.get("period_id").and_then(Value::as_str),
        "fin_storno_ceiling" => row.get("orig_line_id").and_then(Value::as_str),
        "sys_outbox" => row.get("event_id").and_then(Value::as_str),
        "sys_external_effect_intent" => row.get("cmd_id").and_then(Value::as_str),
        "custody_blob" => row.get("blob_ref").and_then(Value::as_str),
        "cmd_receipt" => row
            .get("id")
            .and_then(Value::as_str)
            .or_else(|| row.get("idempotency_key").and_then(Value::as_str)),
        "sys_tenant_sync_seq" => row.get("org_id").and_then(Value::as_str),
        _ => row.get("id").and_then(Value::as_str),
    }
    .unwrap_or("000000");
    ulid_bucket_key(id_str).to_owned()
}

/// Two-phase ULID-bucket Merkle tree + `O(1)` incremental XOR digest (`H_table`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TableMerkleVerifier {
    /// Table name.
    pub table_name: String,
    /// Ordered map from ULID bucket key to bucket BLAKE3 digest.
    pub bucket_digests: BTreeMap<String, [u8; 32]>,
    /// Incremental commutative XOR digest across all rows (`H_table`).
    pub xor_digest: [u8; 32],
    /// Live row count for sanity checks.
    pub row_count: usize,
}

impl TableMerkleVerifier {
    /// Creates an empty verifier for `table_name`.
    #[must_use]
    pub fn new(table_name: impl Into<String>) -> Self {
        Self {
            table_name: table_name.into(),
            bucket_digests: BTreeMap::new(),
            xor_digest: [0u8; 32],
            row_count: 0,
        }
    }

    /// Recomputes one bucket digest from row hashes sorted by raw 32-byte value
    /// (independent of PG/SQLite table scan order).
    pub fn recompute_bucket(&mut self, bucket_key: &str, sorted_row_hashes: &[[u8; 32]]) {
        if sorted_row_hashes.is_empty() {
            self.bucket_digests.remove(bucket_key);
            return;
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"aifina:bucket-v1:");
        hasher.update(self.table_name.as_bytes());
        hasher.update(b":");
        hasher.update(bucket_key.as_bytes());
        for h in sorted_row_hashes {
            hasher.update(h);
        }
        self.bucket_digests
            .insert(bucket_key.to_owned(), *hasher.finalize().as_bytes());
    }

    /// Commutatively toggles `row_hash` into `xor_digest`.
    pub fn xor_toggle_row(&mut self, row_hash: &[u8; 32]) {
        for (acc, b) in self.xor_digest.iter_mut().zip(row_hash.iter()) {
            *acc ^= *b;
        }
    }

    /// Computes the final table Merkle root `BLAKE3` across all ordered buckets.
    #[must_use]
    pub fn root_blake3(&self) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"aifina:table-root-v1:");
        hasher.update(self.table_name.as_bytes());
        for (k, v) in &self.bucket_digests {
            hasher.update(k.as_bytes());
            hasher.update(v);
        }
        *hasher.finalize().as_bytes()
    }
}

/// Precomputes ULID-bucket digests, `xor_digest`, and `row_count` for `rows`.
pub fn precompute_table_buckets(
    table_name: &str,
    rows: &[Value],
) -> Result<TableMerkleVerifier, String> {
    let mut verifier = TableMerkleVerifier::new(table_name);
    let mut buckets: BTreeMap<String, Vec<[u8; 32]>> = BTreeMap::new();

    for row in rows {
        let h = hash_canonical_row_blake3(table_name, row)?;
        verifier.xor_toggle_row(&h);
        verifier.row_count += 1;
        let bkey = row_bucket_key(table_name, row);
        buckets.entry(bkey).or_default().push(h);
    }

    for (bkey, mut hashes) in buckets {
        hashes.sort_unstable();
        verifier.recompute_bucket(&bkey, &hashes);
    }
    Ok(verifier)
}

/// Verifies `SUM(Dr) == SUM(Cr)` and that every `fin_journal_entry` has a matching `fin_entry_seal`
/// on PostgreSQL, returning `(total_debit_minor, total_credit_minor)` as `i128`.
pub async fn verify_ledger_balance_and_seals_pg(
    conn: &mut PgConnection,
    org_id: &str,
) -> Result<(i128, i128), PgStoreError> {
    let unsealed: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM public.fin_journal_entry e
         LEFT JOIN public.fin_entry_seal s
           ON s.org_id = e.org_id AND s.entry_id = e.id
         WHERE e.org_id = $1 AND s.entry_id IS NULL",
    )
    .bind(org_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| PgStoreError::Backend(format!("seal check query failed: {e}")))?;
    if unsealed > 0 {
        return Err(PgStoreError::CutoverAborted(format!(
            "unsealed fin_journal_entry count={unsealed} on org `{org_id}`"
        )));
    }

    let row = sqlx::query(
        "SELECT
             COALESCE(SUM(CASE WHEN side = 'debit'  THEN base_amount_minor ELSE 0 END), 0)::text AS dr_sum,
             COALESCE(SUM(CASE WHEN side = 'credit' THEN base_amount_minor ELSE 0 END), 0)::text AS cr_sum
         FROM public.fin_journal_line
         WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(conn)
    .await
    .map_err(|e| PgStoreError::Backend(format!("Dr/Cr sum query failed: {e}")))?;

    let dr: i128 = row
        .get::<String, _>("dr_sum")
        .parse()
        .map_err(|e| PgStoreError::Backend(format!("bad dr_sum: {e}")))?;
    let cr: i128 = row
        .get::<String, _>("cr_sum")
        .parse()
        .map_err(|e| PgStoreError::Backend(format!("bad cr_sum: {e}")))?;
    if dr != cr {
        return Err(PgStoreError::CutoverAborted(format!(
            "ledger Dr/Cr mismatch on PG `{org_id}`: dr={dr} <> cr={cr}"
        )));
    }
    Ok((dr, cr))
}

/// Verifies `SUM(Dr) == SUM(Cr)` and `fin_entry_seal` completeness on SQLite.
pub fn verify_ledger_balance_and_seals_sqlite(
    conn: &rusqlite::Connection,
    org_id: &str,
) -> Result<(i128, i128), PgStoreError> {
    let unsealed: i64 = conn
        .query_row(
            "SELECT COUNT(*)
             FROM fin_journal_entry e
             LEFT JOIN fin_entry_seal s
               ON s.org_id = e.org_id AND s.entry_id = e.id
             WHERE e.org_id = ?1 AND s.entry_id IS NULL",
            rusqlite::params![org_id],
            |r| r.get(0),
        )
        .map_err(|e| PgStoreError::Backend(format!("SQLite seal check failed: {e}")))?;
    if unsealed > 0 {
        return Err(PgStoreError::CutoverAborted(format!(
            "unsealed SQLite fin_journal_entry count={unsealed}"
        )));
    }

    let (dr_s, cr_s): (String, String) = conn
        .query_row(
            "SELECT
                 CAST(COALESCE(SUM(CASE WHEN side = 'debit'  THEN base_amount_minor ELSE 0 END), 0) AS TEXT),
                 CAST(COALESCE(SUM(CASE WHEN side = 'credit' THEN base_amount_minor ELSE 0 END), 0) AS TEXT)
             FROM fin_journal_line WHERE org_id = ?1",
            rusqlite::params![org_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| PgStoreError::Backend(format!("SQLite Dr/Cr sum failed: {e}")))?;
    let dr: i128 = dr_s.parse().unwrap_or(0);
    let cr: i128 = cr_s.parse().unwrap_or(0);
    if dr != cr {
        return Err(PgStoreError::CutoverAborted(format!(
            "SQLite Dr/Cr mismatch on `{org_id}`: dr={dr} <> cr={cr}"
        )));
    }
    Ok((dr, cr))
}

/// Verifies referential integrity across migrated PG tables for `org_id`.
pub async fn verify_pg_referential_integrity(
    conn: &mut PgConnection,
    org_id: &str,
) -> Result<(), PgStoreError> {
    let orphan_doc_lines: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.doc_line l
         LEFT JOIN public.doc_document d ON d.org_id = l.org_id AND d.id = l.document_id
         WHERE l.org_id = $1 AND d.id IS NULL",
    )
    .bind(org_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    if orphan_doc_lines > 0 {
        return Err(PgStoreError::CutoverAborted(format!(
            "referential integrity failed: {orphan_doc_lines} orphan doc_line rows"
        )));
    }

    let orphan_jlines: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.fin_journal_line l
         LEFT JOIN public.fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id
         WHERE l.org_id = $1 AND e.id IS NULL",
    )
    .bind(org_id)
    .fetch_one(conn)
    .await
    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    if orphan_jlines > 0 {
        return Err(PgStoreError::CutoverAborted(format!(
            "referential integrity failed: {orphan_jlines} orphan fin_journal_line rows"
        )));
    }
    Ok(())
}
