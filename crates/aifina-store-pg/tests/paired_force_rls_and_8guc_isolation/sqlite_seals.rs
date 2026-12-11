use super::*;

pub(super) fn verify_sqlite_seals(
    org_id: &str,
    act_id: &str,
    accounts: &str,
    entry_unsealed: &str,
    fixture: impl Fn(
        &str,
        Option<i64>,
        Option<&str>,
    ) -> Result<aifina_testkit::journal_fixture::JournalSql, String>,
) -> Result<(), String> {
    let acv_51 = aifina_testkit::journal_fixture::CASH_VERSION;
    // 4. SQLite 3.54+ STRICT parity (`T01`, `T11`, `T12`, `QtyScaled11`, WORM) using generated schema!
    let sqlite_sql =
        compile_all_sqlite_migration(&baseline_table_specs()).map_err(|e| e.to_string())?;
    let conn = rusqlite::Connection::open_in_memory().map_err(|e| e.to_string())?;
    conn.execute_batch(&sqlite_sql).map_err(|e| e.to_string())?;

    conn.execute_batch(accounts)
        .map_err(|e| format!("SQLite account seed: {e}"))?;

    // 4a. Unsealed fin_journal_entry in SQLite STRICT MUST fail at COMMIT via DEFERRABLE FK!
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    let rows = fixture(entry_unsealed, None, None)?.headers;
    conn.execute_batch(&rows).map_err(|e| e.to_string())?;
    let sq_commit = conn.execute_batch("COMMIT;");
    assert!(
        sq_commit.is_err(),
        "SQLite STRICT unsealed fin_journal_entry MUST fail at COMMIT via DEFERRABLE FK"
    );
    let _ = conn.execute_batch("ROLLBACK;");

    // 4b. Zero-line sealed entry in SQLite STRICT MUST FAIL with ERR_LEDGER_MIN_LINES (Blocker 1)!
    let entry_sq_zero = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    let rows = fixture(&entry_sq_zero, None, None)?.headers;
    conn.execute_batch(&rows).map_err(|e| e.to_string())?;
    let sq_zero_seal = conn.execute(
        "INSERT INTO fin_entry_seal (org_id, entry_id, sealed_at, sealed_by) VALUES (?1, ?2, 1000, ?3)",
        rusqlite::params![org_id, &entry_sq_zero, act_id],
    );
    let _ = conn.execute_batch("ROLLBACK;");
    assert!(
        sq_zero_seal
            .as_ref()
            .is_err_and(|e| e.to_string().contains("ERR_LEDGER_MIN_LINES")),
        "SQLite STRICT 0-line seal must fail with ERR_LEDGER_MIN_LINES, got {sq_zero_seal:?}"
    );

    // 4c. Unbalanced 2-line sealed entry in SQLite STRICT MUST FAIL with ERR_I1A_BALANCE_MISMATCH!
    let entry_sq_unbal = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    let unbalanced = fixture(&entry_sq_unbal, Some(9_000), None)?;
    let rows = unbalanced.headers + &unbalanced.lines + &unbalanced.pairs;
    conn.execute_batch(&rows).map_err(|e| e.to_string())?;
    let sq_unbal_seal = conn.execute(
        "INSERT INTO fin_entry_seal (org_id, entry_id, sealed_at, sealed_by) VALUES (?1, ?2, 1000, ?3)",
        rusqlite::params![org_id, &entry_sq_unbal, act_id],
    );
    let _ = conn.execute_batch("ROLLBACK;");
    assert!(
        sq_unbal_seal
            .as_ref()
            .is_err_and(|e| e.to_string().contains("ERR_I1A_BALANCE_MISMATCH")),
        "SQLite STRICT unbalanced seal must fail with ERR_I1A_BALANCE_MISMATCH, got {sq_unbal_seal:?}"
    );

    // 4d. Balanced 2-line sealed entry commits cleanly in SQLite STRICT; post-seal append & WORM UPDATE fail!
    let entry_sealed = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    let rows = fixture(&entry_sealed, None, None)?.complete();
    conn.execute_batch(&rows).map_err(|e| e.to_string())?;
    conn.execute_batch("COMMIT;").map_err(|e| e.to_string())?;

    let sq_post_seal = conn.execute(
        "INSERT INTO fin_journal_line \
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, is_red_storno, is_sensitive_entry,recon_bridge_code) \
         VALUES ('jln_01J00000000000000000000305', ?1, 1000, ?2, 'MGMT', 3, 'debit', ?3, 100, 'RUB', 100, 0, 0, 0,'SCOPE_MGMT_ONLY')",
        rusqlite::params![org_id, &entry_sealed, acv_51],
    );
    assert!(
        sq_post_seal
            .as_ref()
            .is_err_and(|e| e.to_string().contains("ERR_ENTRY_ALREADY_SEALED")),
        "SQLite post-seal line append must fail with ERR_ENTRY_ALREADY_SEALED, got {sq_post_seal:?}"
    );

    let sq_worm = conn.execute(
        "UPDATE fin_journal_entry SET description = 'tamper' WHERE id = ?1",
        rusqlite::params![&entry_sealed],
    );
    assert!(
        sq_worm
            .as_ref()
            .is_err_and(|e| e.to_string().contains("ERR_WORM_IMMUTABLE")),
        "SQLite WORM UPDATE must fail with ERR_WORM_IMMUTABLE, got {sq_worm:?}"
    );

    // 4d-R3. Regression (B1): SQLite STRICT MUST reject a zero-line header referencing another entry's valid seal!
    let entry_sq_borrow = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    let borrowed = fixture(&entry_sq_borrow, None, Some(&entry_sealed))?;
    let sq_borrow = conn.execute_batch(&borrowed.headers);
    let _ = conn.execute_batch("ROLLBACK;");
    assert!(
        sq_borrow
            .as_ref()
            .is_err_and(|e| e.to_string().contains("seal_entry_id = id")),
        "SQLite STRICT fin_journal_entry referencing another entry's seal MUST fail CHECK (seal_entry_id = id), got {sq_borrow:?}"
    );

    // 4e. Regression (Major 4): SQLite T11 `ref_jurisdiction` rejects overlapping active versions
    conn.execute(
        "INSERT INTO ref_jurisdiction \
         (id, created_at, valid_from, valid_to, recorded_at, kind, code, path, name_i18n) \
         VALUES ('jur_01J00000000000000000000001', 1000, '2026-01-01', '2026-07-01', 1000, 'country', 'RU', '/RU', '{\"ru\":\"РФ\"}')",
        [],
    )
    .map_err(|e| e.to_string())?;
    let sq_jur_overlap = conn.execute(
        "INSERT INTO ref_jurisdiction \
         (id, created_at, valid_from, valid_to, recorded_at, kind, code, path, name_i18n) \
         VALUES ('jur_01J00000000000000000000002', 1000, '2026-06-01', NULL, 1000, 'country', 'RU', '/RU', '{\"ru\":\"РФ v2\"}')",
        [],
    );
    assert!(
        sq_jur_overlap
            .as_ref()
            .is_err_and(|e| e.to_string().contains("ERR_TEMPORAL_OVERLAP")),
        "SQLite overlapping ref_jurisdiction must fail with ERR_TEMPORAL_OVERLAP, got {sq_jur_overlap:?}"
    );

    // 4f. Regression (Major 5): SQLite `doc_line.qty_scaled11` rejects non-numeric strings, floats, overflow, and embedded NUL-byte suffixes
    conn.execute(
        "INSERT INTO doc_header \
         (id, org_id, created_at, doc_type, draft_revision, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext) \
         VALUES ('doc_01J00000000000000000000001', ?1, 1000, 'INVOICE', 0, 1000, '2026-06-01', 'DRAFT', 'RUB', 0, 0, 'API', '{}')",
        rusqlite::params![org_id],
    )
    .map_err(|e| format!("seed draft doc_header for qty_scaled11 test: {e}"))?;
    for bad_qty in [
        "invalid",
        "",
        "12.34",
        "01",
        "-0",
        "10000000000000000000000000000",
        "1\x00invalid",
        "-1\x00invalid",
        "0\x00invalid",
        "1\x00",
        "\x001",
    ] {
        let bad_res = conn.execute(
            "INSERT INTO doc_line \
             (id, org_id, created_at, document_id, line_no, qty_scaled11, price_minor, amount_minor, tax_amount_minor, ext) \
             VALUES ('dln_01J00000000000000000000001', ?1, 1000, 'doc_01J00000000000000000000001', 1, ?2, 100, 100, 20, '{}')",
            rusqlite::params![org_id, bad_qty],
        );
        assert!(
            bad_res.is_err(),
            "SQLite doc_line.qty_scaled11 MUST reject `{bad_qty:?}`"
        );
    }
    let nul_sql_res = conn.execute(
        "INSERT INTO doc_line \
         (id, org_id, created_at, document_id, line_no, qty_scaled11, price_minor, amount_minor, tax_amount_minor, ext) \
         VALUES ('dln_01J00000000000000000000002', ?1, 1000, 'doc_01J00000000000000000000001', 1, '1' || char(0) || 'invalid', 100, 100, 20, '{}')",
        rusqlite::params![org_id],
    );
    assert!(
        nul_sql_res.is_err(),
        "SQLite doc_line.qty_scaled11 MUST reject SQL `'1' || char(0) || 'invalid'`"
    );
    for (idx, good_qty) in [
        "0",
        "1",
        "100000000000",
        "-500000000000",
        "9999999999999999999999999999",
        "-9999999999999999999999999999",
    ]
    .iter()
    .enumerate()
    {
        let id = format!("dln_01J0000000000000000000001{idx}");
        conn.execute(
            "INSERT INTO doc_line \
             (id, org_id, created_at, document_id, line_no, qty_scaled11, price_minor, amount_minor, tax_amount_minor, ext) \
             VALUES (?1, ?2, 1000, 'doc_01J00000000000000000000001', 1, ?3, 100, 100, 20, '{}')",
            rusqlite::params![&id, org_id, good_qty],
        )
        .map_err(|e| format!("valid qty_scaled11 `{good_qty}` should succeed: {e}"))?;
    }

    Ok(())
}
