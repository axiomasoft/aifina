//! Production P3.3 encrypted SQLite upgrade (`apply_settlement_migration`), `PRAGMA foreign_key_list`,
//! and direct SQLite trigger / authorizer / WORM / 4-component CHECK parity verification.

use aifina_core::{DocumentId, PartyId, PrefixedUlid};
use aifina_store_sqlite::{
    apply_journal_migration, apply_settlement_migration,
    rusqlite::params,
    standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection},
};
use aifina_testkit::journal_history::{RECOVERED, history, predecessor_schema};

pub(super) fn verify_p33_upgrade_and_direct_guards() -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (conn, _lock) = open_hardened_connection(
        &tmp.path().join("p33_upgrade.db"),
        &zeroize::Zeroizing::new([9; 32]),
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;

    // 1. Populate a real encrypted P3.3 SQLite database with sealed entries & NULL `open_item_id`.
    conn.execute_batch(&predecessor_schema(false).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| e.to_string())?;
    conn.execute_batch(&history(false))
        .map_err(|e| e.to_string())?;
    conn.execute_batch("COMMIT; BEGIN IMMEDIATE")
        .map_err(|e| e.to_string())?;
    apply_journal_migration(&conn).map_err(|e| e.to_string())?;
    conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;

    let pre_has_open_item: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'fin_open_item')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if pre_has_open_item {
        return Err("P3.3 predecessor SQLite DB must not yet contain fin_open_item".to_owned());
    }
    let snapshot_lines =
        |c: &aifina_store_sqlite::rusqlite::Connection| -> Result<Vec<String>, String> {
            let mut s = c
            .prepare(
                "SELECT id || '|' || org_id || '|' || entry_id || '|' || book_code || '|' || line_no || '|' || amount_minor || '|' || base_amount_minor || '|' || COALESCE(open_item_id, '<NULL>')
                 FROM fin_journal_line ORDER BY id COLLATE BINARY ASC",
            )
            .map_err(|e| e.to_string())?;
            s.query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())
        };
    let snapshot_seals =
        |c: &aifina_store_sqlite::rusqlite::Connection| -> Result<Vec<String>, String> {
            let mut s = c
                .prepare(
                    "SELECT org_id || '|' || entry_id || '|' || sealed_at || '|' || sealed_by
                 FROM fin_entry_seal ORDER BY entry_id COLLATE BINARY ASC",
                )
                .map_err(|e| e.to_string())?;
            s.query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())
        };
    let pre_lines = snapshot_lines(&conn)?;
    let pre_seals = snapshot_seals(&conn)?;
    let pre_count: i64 = conn
        .query_row(RECOVERED, [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if pre_count != 1 {
        return Err(format!(
            "expected 1 recovered P3.3 entry before upgrade, got {pre_count}"
        ));
    }

    // 2. Run production `apply_settlement_migration` verbatim over the filled P3.3 encrypted DB!
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| e.to_string())?;
    apply_settlement_migration(&conn).map_err(|e| e.to_string())?;
    conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;
    // Idempotent second call must also succeed!
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| e.to_string())?;
    apply_settlement_migration(&conn).map_err(|e| e.to_string())?;
    conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;
    if snapshot_lines(&conn)? != pre_lines || snapshot_seals(&conn)? != pre_seals {
        return Err("SQLite P3.3 upgrade mutated fin_journal_line or fin_entry_seal".to_owned());
    }

    // 3. Assert `PRAGMA foreign_key_list('fin_journal_line')` has real composite FK to `fin_open_item`!
    let fk_cols: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT \"table\", \"from\" FROM pragma_foreign_key_list('fin_journal_line')
                 WHERE \"table\" = 'fin_open_item' ORDER BY seq",
            )
            .map_err(|e| e.to_string())?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    let expected = vec![
        ("fin_open_item".to_owned(), "org_id".to_owned()),
        ("fin_open_item".to_owned(), "book_code".to_owned()),
        ("fin_open_item".to_owned(), "open_item_id".to_owned()),
    ];
    if fk_cols != expected {
        return Err(format!(
            "missing composite FK to fin_open_item after upgrade: {fk_cols:?}"
        ));
    }

    // 4. Assert `PRAGMA foreign_key_check` clean and legacy P3.3 seals + NULL open_item_id preserved.
    let fk_violations: i64 = conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .map_err(|e| e.to_string())?;
    if fk_violations != 0 {
        return Err(format!(
            "PRAGMA foreign_key_check reported {fk_violations} violations"
        ));
    }
    let post_count: i64 = conn
        .query_row(RECOVERED, [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if post_count != 1 {
        return Err("legacy P3.3 sealed entry was not preserved".to_owned());
    }
    let null_lines: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM fin_journal_line WHERE open_item_id IS NULL",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if null_lines == 0 {
        return Err("legacy P3.3 lines with NULL open_item_id were lost".to_owned());
    }

    // 5. Direct SQLite guard & authorizer checks (4-component CHECK, authorizer, WORM, seal, view).
    let (org, entry_id, book): (String, String, String) = conn
        .query_row(
            "SELECT org_id, id, book_code FROM fin_journal_entry LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|e| format!("select fin_journal_entry: {e}"))?;
    let party_id = PartyId::generate();
    let contract_id = PrefixedUlid::generate("cnt").map_err(|e| e.to_string())?;
    let doc_id = DocumentId::generate();
    let oit_1 = PrefixedUlid::generate("oit").map_err(|e| e.to_string())?;
    let oit_2 = PrefixedUlid::generate("oit").map_err(|e| e.to_string())?;

    conn.execute(
        "INSERT INTO party_party (id, org_id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path)
         VALUES (?1, ?2, 1000, 'org', 'P', 'p', '{}', 1, 0, '/')",
        params![party_id.as_str(), &org],
    ).map_err(|e| format!("insert party_party: {e}"))?;
    conn.execute(
        "INSERT INTO cat_contract (id, org_id, created_at, party_id, contract_number, contract_date, currency, is_active, contract_kind, fx_clause_mode, fx_spread_bps)
         VALUES (?1, ?2, 1000, ?3, 'C1', '2026-01-01', 'RUB', 1, 'CUSTOMER', 'NONE', 0)",
        params![contract_id.as_str(), &org, party_id.as_str()],
    ).map_err(|e| format!("insert cat_contract: {e}"))?;

    // 4-component zero-drift CHECK: open_amount=0 with open_vat=1 must fail!
    if conn.execute(
        "INSERT INTO fin_open_item (id, org_id, book_code, item_kind, party_id, contract_id, source_document_id, source_entry_id, economic_date, currency, fx_settlement_mode, orig_amount_minor, open_amount_minor, orig_bu_base_minor, open_bu_base_minor, orig_nu_base_minor, open_nu_base_minor, orig_vat_minor, open_vat_minor, status, created_at, updated_at)
         VALUES (?1, ?2, ?7, 'AR_ADVANCE', ?3, ?4, ?5, ?6, '2026-03-01', 'RUB', 'NONE', 1000, 0, 1000, 0, 1000, 0, 100, 1, 'CLEARED', 1000, 1000)",
        params![oit_1.as_str(), &org, party_id.as_str(), contract_id.as_str(), doc_id.as_str(), &entry_id, &book],
    ).is_ok() {
        return Err("4-component zero-drift CHECK failed to reject open_amount=0 with open_vat=1".to_owned());
    }

    // Insert 2 valid open items; direct UPDATE & DELETE on fin_open_item denied by authorizer!
    for (oid, kind) in [(&oit_1, "AR_INVOICE"), (&oit_2, "AR_ADVANCE")] {
        conn.execute(
            "INSERT INTO fin_open_item (id, org_id, book_code, item_kind, party_id, contract_id, source_document_id, source_entry_id, economic_date, currency, fx_settlement_mode, orig_amount_minor, open_amount_minor, orig_bu_base_minor, open_bu_base_minor, orig_nu_base_minor, open_nu_base_minor, orig_vat_minor, open_vat_minor, status, created_at, updated_at)
             VALUES (?1, ?2, ?8, ?3, ?4, ?5, ?6, ?7, '2026-03-01', 'RUB', 'NONE', 1000, 1000, 1000, 1000, 1000, 1000, 0, 0, 'OPEN', 1000, 1000)",
            params![oid.as_str(), &org, kind, party_id.as_str(), contract_id.as_str(), doc_id.as_str(), &entry_id, &book],
        ).map_err(|e| format!("insert open item: {e}"))?;
    }
    if conn
        .execute(
            "UPDATE fin_open_item SET open_amount_minor = 500 WHERE id = ?1",
            params![oit_1.as_str()],
        )
        .is_ok()
    {
        return Err(
            "direct UPDATE on fin_open_item must be denied by SQLite authorizer".to_owned(),
        );
    }
    if conn
        .execute(
            "DELETE FROM fin_open_item WHERE id = ?1",
            params![oit_1.as_str()],
        )
        .is_ok()
    {
        return Err(
            "direct DELETE on fin_open_item must be denied by SQLite authorizer".to_owned(),
        );
    }

    // Single-leg CLEARING rejected by CHECK!
    if conn.execute(
        "INSERT INTO fin_settlement_batch (id, org_id, book_code, batch_kind, allocation_mode, expected_legs, clearing_entry_id, created_at)
         VALUES (?1, ?2, ?4, 'CLEARING', 'clearing_entry', 1, ?3, 1000)",
        params![PrefixedUlid::generate("sbt").map_err(|e| e.to_string())?.as_str(), &org, &entry_id, &book],
    ).is_ok() {
        return Err("single-leg CLEARING batch must fail CHECK".to_owned());
    }

    // Valid 2-leg batch -> seals automatically -> post-seal append & WORM fail!
    let batch_id = PrefixedUlid::generate("sbt").map_err(|e| e.to_string())?;
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO fin_settlement_batch (id, org_id, book_code, batch_kind, allocation_mode, expected_legs, clearing_entry_id, created_at)
         VALUES (?1, ?2, ?4, 'CLEARING', 'clearing_entry', 2, ?3, 1000)",
        params![batch_id.as_str(), &org, &entry_id, &book],
    ).map_err(|e| format!("insert batch: {e}"))?;
    for (no, oid, role) in [
        (1, &oit_1, "DEBIT_OBLIGATION"),
        (2, &oit_2, "CREDIT_SETTLEMENT"),
    ] {
        let lid = PrefixedUlid::generate("slg").map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO fin_settlement_leg (id, org_id, batch_id, leg_no, open_item_id, leg_role, delta_amount_minor, delta_bu_base_minor, delta_nu_base_minor, delta_vat_minor, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, -500, -500, -500, 0, 1000)",
            params![lid.as_str(), &org, batch_id.as_str(), no, oid.as_str(), role],
        ).map_err(|e| e.to_string())?;
    }
    conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;

    // Post-seal append fails with ERR_SETTLEMENT_BATCH_SEALED!
    let extra = conn.execute(
        "INSERT INTO fin_settlement_leg (id, org_id, batch_id, leg_no, open_item_id, leg_role, delta_amount_minor, delta_bu_base_minor, delta_nu_base_minor, delta_vat_minor, created_at)
         VALUES (?1, ?2, ?3, 3, ?4, 'DEBIT_OBLIGATION', -100, -100, -100, 0, 1000)",
        params![PrefixedUlid::generate("slg").map_err(|e| e.to_string())?.as_str(), &org, batch_id.as_str(), oit_1.as_str()],
    );
    if !extra
        .err()
        .is_some_and(|e| e.to_string().contains("ERR_SETTLEMENT_BATCH_SEALED"))
    {
        return Err("post-seal leg append must fail with ERR_SETTLEMENT_BATCH_SEALED".to_owned());
    }

    // WORM UPDATE/DELETE on batch & leg fail with ERR_LEDGER_IMMUTABLE / ERR_WORM_IMMUTABLE!
    for sql in [
        "UPDATE fin_settlement_batch SET write_off_reason = 'x' WHERE id = ?1",
        "DELETE FROM fin_settlement_batch WHERE id = ?1",
        "UPDATE fin_settlement_leg SET delta_amount_minor = 0 WHERE batch_id = ?1",
        "DELETE FROM fin_settlement_leg WHERE batch_id = ?1",
    ] {
        let err = conn
            .execute(sql, params![batch_id.as_str()])
            .err()
            .ok_or("WORM must reject mutation")?;
        let msg = err.to_string();
        if !msg.contains("ERR_LEDGER_IMMUTABLE") && !msg.contains("ERR_WORM_IMMUTABLE") {
            return Err(format!(
                "expected WORM immutability error for `{sql}`, got `{msg}`"
            ));
        }
    }

    // Verify fin_settlement_allocation view returns exact 1 row for 2-leg batch!
    let alloc_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM fin_settlement_allocation WHERE id = ?1",
            params![batch_id.as_str()],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if alloc_count != 1 {
        return Err(format!(
            "expected 1 row in fin_settlement_allocation, got {alloc_count}"
        ));
    }

    Ok(())
}

/// Audits the reopened encrypted SQLite standalone store directly after `exercise_after_restart`
/// to prove that mid-TX rollback after the first clearing leg left 0 `local_cmd_receipt` and 0
/// `sync_outbox` rows for the aborted 200k payment, while the 100k retry persisted 1 of each.
pub(super) fn verify_sqlite_rollback_receipt_and_outbox(
    store_dir: &std::path::Path,
    org_id: &str,
    password: &str,
) -> Result<(), String> {
    let ks = aifina_store_sqlite::three_slot_keystore::ThreeSlotKeystoreFile::read_from_file(
        &store_dir.join("standalone.aifina.keystore"),
    )
    .map_err(|e| e.to_string())?;
    let bundle = ks
        .unlock_with_master_password(password.as_bytes())
        .map_err(|e| e.to_string())?;
    let dek = bundle.dek_zeroizing();
    let (conn, _lock) = open_hardened_connection(
        &store_dir.join("standalone.aifina"),
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;

    let count = |sql: &str| -> Result<i64, String> {
        conn.query_row(sql, params![org_id], |r| r.get(0))
            .map_err(|e| e.to_string())
    };
    let bad_r = count(
        "SELECT COUNT(*) FROM local_cmd_receipt WHERE org_id = ?1 AND idempotency_key = 'metadata-contract-rb-audit-no-receipt'",
    )?;
    let ok_r = count(
        "SELECT COUNT(*) FROM local_cmd_receipt WHERE org_id = ?1 AND idempotency_key = 'metadata-contract-rb-after-first-leg'",
    )?;
    let bad_o = count(
        "SELECT COUNT(*) FROM sync_outbox WHERE org_id = ?1 AND idempotency_key = 'metadata-contract-rb-audit-no-receipt'",
    )?;
    let ok_o = count(
        "SELECT COUNT(*) FROM sync_outbox WHERE org_id = ?1 AND idempotency_key = 'metadata-contract-rb-after-first-leg'",
    )?;
    if bad_r != 0 || ok_r != 1 || bad_o != 0 || ok_o != 1 {
        return Err(format!(
            "SQLite rollback receipt/outbox mismatch: bad_r={bad_r} ok_r={ok_r} bad_o={bad_o} ok_o={ok_o}"
        ));
    }
    Ok(())
}
