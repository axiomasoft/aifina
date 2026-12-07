//! Upgrade a populated encrypted predecessor and exercise the connection-level guards.
use aifina_store_sqlite::{
    apply_journal_migration, rusqlite,
    standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection},
};
use aifina_testkit::journal_history::{GROUP, RECOVERED, history, predecessor_schema};
fn catalog(conn: &rusqlite::Connection) -> rusqlite::Result<Vec<String>> {
    let sql = "
      WITH journal AS (SELECT name FROM sqlite_schema WHERE type='table' AND
         (name LIKE 'fin_journal_%' OR name LIKE 'rpt_rollup_%' OR name IN
          ('fin_group_anchor','fin_entry_seal','fin_period_lock','fin_tax_period_lock','fin_posting_group','fin_storno_ceiling','fin_soft_post_admission')))
      SELECT j.name||'|column|'||c.name||'|'||c.type||'|'||c.[notnull]||'|'||c.pk FROM journal j, pragma_table_info(j.name) c
      UNION ALL SELECT j.name||'|fk|'||f.[table]||'|'||f.[from]||'|'||f.[to] FROM journal j, pragma_foreign_key_list(j.name) f
      UNION ALL SELECT j.name||'|index|'||i.name||'|'||i.[unique]||'|'||x.seqno||'|'||x.name
          FROM journal j, pragma_index_list(j.name) i, pragma_index_info(i.name) x
      UNION ALL SELECT j.name||'|trigger|'||t.name FROM journal j JOIN sqlite_schema t ON t.tbl_name=j.name AND t.type='trigger'
      ORDER BY 1";
    conn.prepare(sql)?.query_map([], |r| r.get(0))?.collect()
}
#[test]
fn encrypted_predecessor_history_and_guards() -> Result<(), Box<dyn std::error::Error>> {
    for ambiguous in [false, true] {
        let tmp = tempfile::tempdir()?;
        let (conn, _lock) = open_hardened_connection(
            &tmp.path().join("history.db"),
            &zeroize::Zeroizing::new([7; 32]),
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )?;
        conn.execute_batch(&predecessor_schema(false)?)?;
        conn.execute_batch("BEGIN IMMEDIATE")?;
        aifina_store_sqlite::adapters::coa::apply_coa_dimensions_migration(&conn)?;
        conn.execute_batch(&history(ambiguous))?;
        conn.execute_batch("COMMIT; BEGIN IMMEDIATE")?;
        let result = apply_journal_migration(&conn);
        if ambiguous {
            assert!(result.err().is_some_and(|e| e.to_string().contains(GROUP)));
            conn.execute_batch("ROLLBACK")?;
            assert_eq!(conn.query_row("SELECT count(*) FROM pragma_table_info('fin_journal_entry') WHERE name='posting_group_id'",[],|r|r.get::<_,i64>(0))?,0);
            continue;
        }
        result?;

        let (fresh, _fresh_lock) = open_hardened_connection(
            &tmp.path().join("fresh.db"),
            &zeroize::Zeroizing::new([8; 32]),
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )?;
        fresh.execute_batch("BEGIN IMMEDIATE")?;
        aifina_store_sqlite::adapters::metadata::apply_metadata_migration(&fresh)?;
        aifina_store_sqlite::adapters::coa::apply_coa_dimensions_migration(&fresh)?;
        aifina_store_sqlite::apply_journal_migration(&fresh)?;
        aifina_store_sqlite::apply_settlement_migration(&fresh)?;
        fresh.execute_batch("COMMIT")?;
        conn.execute_batch("SAVEPOINT upgraded_catalog")?;
        aifina_store_sqlite::apply_settlement_migration(&conn)?;
        assert_eq!(catalog(&conn)?, catalog(&fresh)?);
        conn.execute_batch("ROLLBACK TO upgraded_catalog; RELEASE upgraded_catalog")?;
        conn.execute_batch("COMMIT")?;
        assert_eq!(conn.query_row(RECOVERED, [], |r| r.get::<_, i64>(0))?, 1);
        let original: String =
            conn.query_row("SELECT payload FROM fin_posting_group", [], |r| r.get(0))?;
        super::direct::exercise(&conn, &serde_json::from_str(&original)?)?;
        super::scope::exercise(&conn, &original)?;
        for (sql, expected) in [
            (
                "UPDATE fin_journal_line SET base_amount_minor=1",
                "ERR_WORM_IMMUTABLE",
            ),
            ("DELETE FROM fin_journal_entry", "ERR_WORM_IMMUTABLE"),
            ("DELETE FROM fin_entry_seal", "ERR_WORM_IMMUTABLE"),
            (
                "INSERT INTO fin_posting_line SELECT * FROM fin_journal_line LIMIT 1",
                "ERR_ENTRY_ALREADY_SEALED",
            ),
            (
                "INSERT INTO fin_journal_corr_pair SELECT * FROM fin_journal_corr_pair LIMIT 1",
                "ERR_ENTRY_ALREADY_SEALED",
            ),
            ("DELETE FROM fin_storno_ceiling", "not authorized"),
        ] {
            let error = conn
                .execute(sql, [])
                .err()
                .ok_or("direct journal write must fail")?;
            assert!(error.to_string().contains(expected), "{sql}: {error}");
        }
    }
    Ok(())
}
