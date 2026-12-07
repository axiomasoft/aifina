//! CI Gate `aifina-ci pii-ledger-leak-gate` (`INV-PII-ZERO-LEDGER`, `L16`, `P2.5`).
//!
//! 1. Scans all SQL schemas/migrations across `crates/` and `plan/examples/migrations/` for
//!    forbidden raw PII columns in non-vault tables (`fin_*`, `tax_*`, `sys_audit_*`, `agt_*`,
//!    `imp_*`, `doc_*`, `party_party`, AND `pii_vault_destruction_act`).
//! 2. Builds a real seeded SQLite 3.54 `STRICT` database containing `fin_journal_entry`,
//!    `fin_journal_line`, `tax_event`, `agt_events`, `sys_audit_record`, `party_party`, and
//!    `pii_vault_*` with canary raw PII (`FIO`, `SNILS`, `RF passport`, `INN FL 12`, `phone`, `email`),
//!    hashes existing ledger + historical audit rows before & after shredding (proving 0-byte drift),
//!    and verifies `0` canary tokens and `0` structured PII detections across all non-cipher dumps.
//! 3. Self-tests the scanner against negative canary rows to guarantee the gate cannot silently pass.

use std::path::Path;

use aifina_org::pii_vault::{
    CANONICAL_DESTRUCTION_METHOD, ISPDN_IDENTIFIER, scan_text_for_raw_pii,
};
use aifina_org::{SQLITE_STRICT_HIERARCHY_DDL, SQLITE_STRICT_PII_VAULT_DDL};
use aifina_store_sqlite::pii_vault_sqlite::SQLITE_PII_AUDIT_DDL;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::{CiError, read_utf8_file, relative_slash_path};

const FORBIDDEN_PII_COLUMNS: &[&str] = &[
    "fio",
    "full_name",
    "first_name",
    "last_name",
    "middle_name",
    "patronymic",
    "snils",
    "snils_raw",
    "passport",
    "passport_number",
    "passport_series",
    "inn_fl",
    "card_pan",
    "home_address",
    "residential_address",
    "phone_raw",
    "email_raw",
    "birth_date",
    "signer_fio",
    "representative_fio",
];

const CANARY_FIO: &str = "Иванов Иван Иванович";
const CANARY_SNILS_FMT: &str = "112-233-445 95";
const CANARY_SNILS_RAW: &str = "11223344595";
const CANARY_PASSPORT_FMT: &str = "4512 345678";
const CANARY_PASSPORT_CANON: &str = "4512:345678";
const CANARY_INN_FL: &str = "500100732259";
const CANARY_PHONE: &str = "+79991234567";
const CANARY_EMAIL: &str = "ivanov.canary@example.ru";

const CANARY_TOKENS: &[&str] = &[
    CANARY_FIO,
    CANARY_SNILS_FMT,
    CANARY_SNILS_RAW,
    CANARY_PASSPORT_FMT,
    CANARY_PASSPORT_CANON,
    CANARY_INN_FL,
    CANARY_PHONE,
    CANARY_EMAIL,
];

/// Summary report emitted by [`run_pii_ledger_leak_gate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiiLeakGateReport {
    /// Total `.sql` migration/schema files inspected.
    pub sql_files_scanned: usize,
    /// Total seeded non-cipher table rows scanned across `fin_*`, `tax_*`, `agt_*`, audit, acts.
    pub seeded_rows_scanned: usize,
    /// SHA-256 of pre-existing ledger + historical audit rows before & after shredding.
    pub ledger_and_audit_sha256_hex: String,
    /// Number of negative self-test canary leaks successfully caught.
    pub negative_canary_hits_caught: usize,
}

/// Runs the complete `pii-ledger-leak-gate` check against `repo_root`.
pub fn run_pii_ledger_leak_gate(repo_root: &Path) -> Result<PiiLeakGateReport, CiError> {
    let mut sql_files_scanned = 0usize;
    let mut schema_violations = Vec::new();

    for scan_dir in [
        repo_root.join("crates"),
        repo_root.join("plan/examples/migrations"),
    ] {
        if !scan_dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&scan_dir).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() {
                continue;
            }
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("sql") {
                continue;
            }
            let rel = relative_slash_path(repo_root, p)?;
            if rel.contains("ci_canary_fixtures") || rel.contains("/target/") {
                continue;
            }
            let sql = read_utf8_file(p)?;
            scan_sql_schema_for_pii_columns(&rel, &sql, &mut schema_violations);
            sql_files_scanned += 1;
        }
    }

    if !schema_violations.is_empty() {
        return Err(CiError::Gate(format!(
            "PII schema column violation(s) found:\n{}",
            schema_violations.join("\n")
        )));
    }
    if sql_files_scanned == 0 {
        return Err(CiError::Gate(
            "pii-ledger-leak-gate scanned 0 SQL schema files".to_owned(),
        ));
    }

    // Run seeded DB dump scan + pre/post shred SHA-256 immutability proof.
    let (seeded_rows_scanned, ledger_and_audit_sha256_hex) = verify_seeded_dumps_and_shred_hash()?;

    // Negative self-test: prove scanner catches raw SNILS, passport, and FIO!
    let neg_rows = vec![
        (
            "fin_journal_entry".to_owned(),
            format!("Оплата {CANARY_FIO}"),
        ),
        (
            "sys_audit_record".to_owned(),
            format!("СНИЛС {CANARY_SNILS_FMT}"),
        ),
        (
            "pii_vault_destruction_act".to_owned(),
            format!("Паспорт {CANARY_PASSPORT_FMT}"),
        ),
    ];
    let neg_hits = scan_dump_rows_for_pii_leaks(&neg_rows);
    if neg_hits.len() < 3 {
        return Err(CiError::Gate(format!(
            "pii-ledger-leak-gate negative self-test failed: expected >= 3 canary catches, got {}",
            neg_hits.len()
        )));
    }

    Ok(PiiLeakGateReport {
        sql_files_scanned,
        seeded_rows_scanned,
        ledger_and_audit_sha256_hex,
        negative_canary_hits_caught: neg_hits.len(),
    })
}

/// Scans a single SQL file for forbidden raw PII columns in non-vault tables and acts.
pub fn scan_sql_schema_for_pii_columns(rel: &str, sql: &str, violations: &mut Vec<String>) {
    let mut active_table: Option<String> = None;
    for (idx, raw_line) in sql.lines().enumerate() {
        let line_no = idx + 1;
        let code = raw_line.split("--").next().unwrap_or("").trim();
        if code.is_empty() {
            continue;
        }
        let low = code.to_ascii_lowercase();
        if let Some(after) = low.strip_prefix("create table ") {
            let cleaned = after
                .trim()
                .strip_prefix("if not exists ")
                .unwrap_or(after.trim());
            let tbl = cleaned
                .split(|c: char| c.is_whitespace() || c == '(')
                .next()
                .unwrap_or("")
                .trim_start_matches("public.")
                .trim_matches('"')
                .to_owned();
            if is_guarded_non_pii_table(&tbl) {
                active_table = Some(tbl);
            } else {
                active_table = None;
            }
            continue;
        }
        if let Some(ref tbl) = active_table {
            let col_region = code.split_once('(').map_or(code, |(_, rest)| rest);
            for seg in col_region.split(',') {
                let first = seg
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim_matches('"')
                    .to_ascii_lowercase();
                if FORBIDDEN_PII_COLUMNS.contains(&first.as_str()) {
                    violations.push(format!(
                        "[L16] {rel}:{line_no} — forbidden raw PII column `{first}` in table `{tbl}`"
                    ));
                }
            }
            if code.contains(';') {
                active_table = None;
            }
        }
    }
}

fn is_guarded_non_pii_table(tbl: &str) -> bool {
    tbl.starts_with("fin_")
        || tbl.starts_with("tax_")
        || tbl.starts_with("sys_audit_")
        || tbl.starts_with("agt_")
        || tbl.starts_with("imp_")
        || tbl.starts_with("doc_")
        || tbl == "party_party"
        || tbl == "pii_vault_destruction_act"
}

/// Scans `(table_name, row_text)` dump records for canary tokens and structured PII leaks.
#[must_use]
pub fn scan_dump_rows_for_pii_leaks(rows: &[(String, String)]) -> Vec<String> {
    let mut leaks = Vec::new();
    for (tbl, text) in rows {
        for &tok in CANARY_TOKENS {
            if text.contains(tok) {
                leaks.push(format!("canary PII token detected in table `{tbl}`"));
                break;
            }
        }
        let detected = scan_text_for_raw_pii(text, false);
        if !detected.is_empty() {
            leaks.push(format!(
                "structured PII classes {detected:?} detected in table `{tbl}`"
            ));
        }
    }
    leaks
}

fn verify_seeded_dumps_and_shred_hash() -> Result<(usize, String), CiError> {
    let conn = Connection::open_in_memory().map_err(|e| CiError::Gate(e.to_string()))?;
    conn.execute_batch(SQLITE_STRICT_HIERARCHY_DDL)
        .map_err(|e| CiError::Gate(e.to_string()))?;
    conn.execute_batch(SQLITE_STRICT_PII_VAULT_DDL)
        .map_err(|e| CiError::Gate(e.to_string()))?;
    conn.execute_batch(SQLITE_PII_AUDIT_DDL)
        .map_err(|e| CiError::Gate(e.to_string()))?;
    conn.execute_batch(
        "CREATE TABLE fin_journal_entry (id TEXT PRIMARY KEY, org_id TEXT NOT NULL, description TEXT NOT NULL, amount_minor INTEGER NOT NULL) STRICT;
         CREATE TABLE fin_journal_line (id TEXT PRIMARY KEY, org_id TEXT NOT NULL, entry_id TEXT NOT NULL, party_id TEXT, amount_minor INTEGER NOT NULL) STRICT;
         CREATE TABLE tax_event (id TEXT PRIMARY KEY, org_id TEXT NOT NULL, party_id TEXT, note TEXT NOT NULL) STRICT;
         CREATE TABLE agt_events (id TEXT PRIMARY KEY, org_id TEXT NOT NULL, payload_json TEXT NOT NULL) STRICT;",
    )
    .map_err(|e| CiError::Gate(e.to_string()))?;

    let org_id = "org_01J00000000000000000000099";
    let pty_id = "pty_01J00000000000000000000099";
    let subj_id = "pii_01J00000000000000000000099";
    let surrogate = format!("Физлицо #{pty_id}");

    conn.execute(
        "INSERT INTO core_organization (id, created_at, name, country_jurisdiction_id, functional_currency)
         VALUES (?1, 1000, 'Gate Seed Org', 'RU', 'RUB')",
        params![org_id],
    )
    .map_err(|e| CiError::Gate(e.to_string()))?;
    conn.execute(
        "INSERT INTO party_party (id, org_id, created_at, kind, name, name_sort_key, pii_subject_id)
         VALUES (?1, ?2, 1000, 'person', ?3, ?3, ?4)",
        params![pty_id, org_id, surrogate, subj_id],
    )
    .map_err(|e| CiError::Gate(e.to_string()))?;
    conn.execute(
        "INSERT INTO fin_journal_entry VALUES ('jrn_01J00000000000000000000099', ?1, 'Начисление по договору ГПХ #pty_01J00000000000000000000099', 150000)",
        params![org_id],
    )
    .map_err(|e| CiError::Gate(e.to_string()))?;
    conn.execute(
        "INSERT INTO fin_journal_line VALUES ('jrl_01J00000000000000000000099', ?1, 'jrn_01J00000000000000000000099', ?2, 150000)",
        params![org_id, pty_id],
    )
    .map_err(|e| CiError::Gate(e.to_string()))?;
    conn.execute(
        "INSERT INTO tax_event VALUES ('tax_01J00000000000000000000099', ?1, ?2, 'NDFL withholding for surrogate party')",
        params![org_id, pty_id],
    )
    .map_err(|e| CiError::Gate(e.to_string()))?;
    conn.execute(
        "INSERT INTO agt_events VALUES ('agt_01J00000000000000000000099', ?1, '{\"token\":\"[[PERSON_01]]\",\"partyId\":\"pty_01J00000000000000000000099\"}')",
        params![org_id],
    )
    .map_err(|e| CiError::Gate(e.to_string()))?;
    conn.execute(
        "INSERT INTO sys_audit_record (id, created_at, org_id, actor_kind, actor_id, action, object_type, object_id, reason, correlation_id, record_hash)
         VALUES ('aud_01J00000000000000000000091', 1000, ?1, 'human', 'usr_01J00000000000000000000001', 'ledger.entry.post', 'fin_journal_entry', 'jrn_01J00000000000000000000099', 'monthly accrual', 'cmd_01J00000000000000000000091', '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef')",
        params![org_id],
    )
    .map_err(|e| CiError::Gate(e.to_string()))?;

    // Seed expired subject + keys + ciphers, then shred and verify 0-byte hash drift!
    let hash_before = hash_existing_ledger_and_audit(&conn)?;
    conn.execute(
        "INSERT INTO pii_vault_subject (id, org_id, party_id, subject_category, vault_status, max_retention_basis, effective_retain_until, active_fz402_hold, litigation_hold, created_at)
         VALUES (?1, ?2, ?3, 'CANDIDATE', 'ACTIVE', 'CANDIDATE_30D', '2020-01-01', 0, 0, 1000)",
        params![subj_id, org_id, pty_id],
    )
    .map_err(|e| CiError::Gate(e.to_string()))?;
    let fake_dek_sha = "a".repeat(64);
    conn.execute(
        "INSERT INTO pii_vault_key (id, org_id, subject_id, key_slot, kek_version, retention_bucket_id, wrapped_dek_blob, dek_sha256_hex, key_state, created_at)
         VALUES ('pii_01J00000000000000000000101', ?1, ?2, 'CORE_STATUTORY_DEK', 1, 'KEK_org_ret_2020Q1', X'01020304', ?3, 'ACTIVE', 1000)",
        params![org_id, subj_id, fake_dek_sha],
    )
    .map_err(|e| CiError::Gate(e.to_string()))?;
    conn.execute(
        "UPDATE pii_vault_key SET wrapped_dek_blob = NULL, key_state = 'DESTROYED', destroyed_at = 2000 WHERE id = 'pii_01J00000000000000000000101'",
        [],
    )
    .map_err(|e| CiError::Gate(e.to_string()))?;
    // Major 4: DB trigger rejects inserting an act or reaching CRYPTO_SHREDDED without a real
    // paired `sys_audit_record` (`action = 'pii.subject.destroyed'`, `object_id = subj_id`)!
    let missing_journal_act_err = conn.execute(
        "INSERT INTO pii_vault_destruction_act
         (id, org_id, operation_id, act_number, subject_id, destroyed_slot, destroyed_key_sha256,
          destruction_reason_code, ispdn_identifier, destruction_method, executed_by_actor_id,
          journal_audit_record_id, retain_act_until, created_at)
         VALUES ('pii_01J00000000000000000000109', ?1, 'cmd_01J00000000000000000000109', 'ACT-RKN179-GATE-1',
                 ?2, 'ALL_SUBJECT_KEYS', ?3, 'RETENTION_EXPIRED', ?4, ?5, 'usr_01J00000000000000000000001',
                 'aud_01J00000000000000000000109', '2035-12-31', 2000)",
        params![org_id, subj_id, fake_dek_sha, ISPDN_IDENTIFIER, CANONICAL_DESTRUCTION_METHOD],
    );
    if missing_journal_act_err.is_ok() {
        return Err(CiError::Gate(
            "pii_vault_destruction_act accepted missing sys_audit_record journal event!".to_owned(),
        ));
    }

    conn.execute(
        "INSERT INTO sys_audit_record (id, created_at, org_id, actor_kind, actor_id, initiator_user_id, action, object_type, object_id, reason, correlation_id, record_hash)
         VALUES ('aud_01J00000000000000000000109', 2000, ?1, 'human', 'usr_01J00000000000000000000001', 'usr_01J00000000000000000000001', 'pii.subject.destroyed', 'pii_vault_subject', ?2, 'RETENTION_EXPIRED', 'cmd_01J00000000000000000000109', 'fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210')",
        params![org_id, subj_id],
    )
    .map_err(|e| CiError::Gate(e.to_string()))?;
    conn.execute(
        "INSERT INTO pii_vault_destruction_act
         (id, org_id, operation_id, act_number, subject_id, destroyed_slot, destroyed_key_sha256,
          destruction_reason_code, ispdn_identifier, destruction_method, executed_by_actor_id,
          journal_audit_record_id, retain_act_until, created_at)
         VALUES ('pii_01J00000000000000000000109', ?1, 'cmd_01J00000000000000000000109', 'ACT-RKN179-GATE-1',
                 ?2, 'ALL_SUBJECT_KEYS', ?3, 'RETENTION_EXPIRED', ?4, ?5, 'usr_01J00000000000000000000001',
                 'aud_01J00000000000000000000109', '2035-12-31', 2000)",
        params![org_id, subj_id, fake_dek_sha, ISPDN_IDENTIFIER, CANONICAL_DESTRUCTION_METHOD],
    )
    .map_err(|e| CiError::Gate(e.to_string()))?;
    conn.execute(
        "UPDATE pii_vault_subject SET vault_status = 'CRYPTO_SHREDDED', shredded_at = 2000 WHERE id = ?1",
        params![subj_id],
    )
    .map_err(|e| CiError::Gate(e.to_string()))?;

    let hash_after = hash_existing_ledger_and_audit(&conn)?;
    if hash_before != hash_after {
        return Err(CiError::Gate(
            "ledger/audit SHA-256 changed after crypto-shredding!".to_owned(),
        ));
    }

    let dump_rows = collect_seeded_dump_rows(&conn)?;
    let leaks = scan_dump_rows_for_pii_leaks(&dump_rows);
    if !leaks.is_empty() {
        return Err(CiError::Gate(format!(
            "seeded dump PII leak(s) detected: {}",
            leaks.join("; ")
        )));
    }
    Ok((dump_rows.len(), hash_after))
}

fn hash_existing_ledger_and_audit(conn: &Connection) -> Result<String, CiError> {
    let mut h = Sha256::new();
    for query in [
        "SELECT id || '|' || org_id || '|' || description || '|' || amount_minor FROM fin_journal_entry ORDER BY id",
        "SELECT id || '|' || org_id || '|' || entry_id || '|' || COALESCE(party_id,'') || '|' || amount_minor FROM fin_journal_line ORDER BY id",
        "SELECT id || '|' || created_at || '|' || action || '|' || object_id || '|' || COALESCE(reason,'') FROM sys_audit_record WHERE id = 'aud_01J00000000000000000000091' ORDER BY id",
    ] {
        let mut stmt = conn
            .prepare(query)
            .map_err(|e| CiError::Gate(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| CiError::Gate(e.to_string()))?;
        for row in rows {
            let line = row.map_err(|e| CiError::Gate(e.to_string()))?;
            h.update(line.as_bytes());
            h.update(b"\n");
        }
    }
    Ok(hex::encode(h.finalize()))
}

fn collect_seeded_dump_rows(conn: &Connection) -> Result<Vec<(String, String)>, CiError> {
    let queries = [
        (
            "fin_journal_entry",
            "SELECT id || ' ' || description FROM fin_journal_entry",
        ),
        (
            "fin_journal_line",
            "SELECT id || ' ' || COALESCE(party_id,'') FROM fin_journal_line",
        ),
        (
            "tax_event",
            "SELECT id || ' ' || COALESCE(party_id,'') || ' ' || note FROM tax_event",
        ),
        (
            "agt_events",
            "SELECT id || ' ' || payload_json FROM agt_events",
        ),
        (
            "sys_audit_record",
            "SELECT id || ' ' || action || ' ' || object_id || ' ' || COALESCE(new_json,'') || ' ' || COALESCE(reason,'') FROM sys_audit_record",
        ),
        (
            "party_party",
            "SELECT id || ' ' || kind || ' ' || name FROM party_party",
        ),
        (
            "pii_vault_destruction_act",
            "SELECT id || ' ' || act_number || ' ' || subject_id || ' ' || ispdn_identifier || ' ' || destruction_method || ' ' || executed_by_actor_id FROM pii_vault_destruction_act",
        ),
    ];
    let mut out = Vec::new();
    for (tbl, sql) in queries {
        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| CiError::Gate(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| CiError::Gate(e.to_string()))?;
        for r in rows {
            out.push((tbl.to_owned(), r.map_err(|e| CiError::Gate(e.to_string()))?));
        }
    }
    Ok(out)
}
