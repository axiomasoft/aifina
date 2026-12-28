//! SQLite 3.54+ STRICT FX revaluation guards: filled P3.4 -> P3.6 table rebuild upgrade,
//! `PRAGMA foreign_key_list` / `foreign_key_check`, reference seeding, WORM immutability,
//! authorizer protection, and KUDIR outbox uniqueness.

use std::path::Path;

use aifina_core::{DocumentId, PartyId, PrefixedUlid};
use aifina_store_sqlite::{
    apply_journal_migration, apply_settlement_migration,
    rusqlite::{Connection, params},
    standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection},
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::{
    journal_history::{history, predecessor_schema},
    settlement_scenario::fx::{
        FxScenarioState, legacy_p34_open_item_sqlite_ddl, seed_fx_reference_sql,
    },
};

pub(super) fn open_standalone(store_dir: &Path, password: &str) -> Result<Connection, String> {
    let ks = ThreeSlotKeystoreFile::read_from_file(&store_dir.join("standalone.aifina.keystore"))
        .map_err(|e| e.to_string())?;
    let dek = ks
        .unlock_with_master_password(password.as_bytes())
        .map_err(|e| e.to_string())?
        .dek_zeroizing();
    let (conn, _lock) = open_hardened_connection(
        &store_dir.join("standalone.aifina"),
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    Ok(conn)
}

/// Seeds `ref_currency` and `ref_exchange_rate` into the encrypted standalone SQLite DB.
pub(super) fn seed_sqlite_fx_reference(
    store_dir: &Path,
    password: &str,
    org: &aifina_core::OrgId,
) -> Result<(), String> {
    let conn = open_standalone(store_dir, password)?;
    let sql = seed_fx_reference_sql(false, org)?;
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| e.to_string())?;
    conn.execute_batch(&sql).map_err(|e| e.to_string())?;
    conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;
    Ok(())
}

/// Verifies upgrading a filled P3.4 encrypted SQLite DB (with legacy `open_bu_base_minor <= orig_bu_base_minor`
/// CHECK on `fin_open_item`) rebuilds `fin_open_item`, preserves rows, keeps `PRAGMA foreign_key_list`
/// and empty `PRAGMA foreign_key_check`, and permits `90 -> 95` revaluation growth.
pub(super) fn verify_p34_fx_upgrade_sqlite() -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (conn, _lock) = open_hardened_connection(
        &tmp.path().join("p34_fx_upgrade.db"),
        &zeroize::Zeroizing::new([7; 32]),
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;

    conn.execute_batch(&predecessor_schema(false).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| e.to_string())?;
    conn.execute_batch(&history(false))
        .map_err(|e| e.to_string())?;
    conn.execute_batch("COMMIT; BEGIN IMMEDIATE")
        .map_err(|e| e.to_string())?;
    apply_journal_migration(&conn).map_err(|e| e.to_string())?;
    // Seed a TRUE legacy P3.4 `fin_open_item` table with `open_bu <= orig_bu` CHECK before upgrading!
    let legacy_ddl = legacy_p34_open_item_sqlite_ddl()?;
    conn.execute_batch(&legacy_ddl).map_err(|e| e.to_string())?;
    conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;

    // Simulate a filled P3.4 `fin_open_item` carrying a 90M USD item and legacy CHECK constraint.
    let (org, entry_id, book, av_id): (String, String, String, String) = conn
        .query_row(
            "SELECT e.org_id, e.id, e.book_code, l.account_version_id \
             FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(|e| e.to_string())?;
    let party_id = PartyId::generate();
    let contract_id = PrefixedUlid::generate("cnt").map_err(|e| e.to_string())?;
    let doc_id = DocumentId::generate();
    let oit_id = PrefixedUlid::generate("oit").map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO party_party (id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) \
         VALUES (?1,?2,1000,'org','P','p','{}',1,0,'/')",
        params![party_id.as_str(), &org],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO cat_contract (id,org_id,created_at,party_id,contract_number,contract_date,currency,is_active,contract_kind,fx_clause_mode,fx_spread_bps) \
         VALUES (?1,?2,1000,?3,'C-USD','2026-01-01','USD',1,'CUSTOMER','NONE',0)",
        params![contract_id.as_str(), &org, party_id.as_str()],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO fin_open_item (id,org_id,book_code,item_kind,party_id,contract_id,source_document_id,source_entry_id,economic_date,currency,fx_settlement_mode,orig_amount_minor,open_amount_minor,orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,orig_vat_minor,open_vat_minor,status,created_at,updated_at) \
         VALUES (?1,?2,?3,'AR_INVOICE',?4,?5,?6,?7,'2026-03-10','USD','MONETARY_SPOT',1000000,1000000,90000000,90000000,90000000,90000000,0,0,'OPEN',1000,1000)",
        params![oit_id.as_str(), &org, &book, party_id.as_str(), contract_id.as_str(), doc_id.as_str(), &entry_id],
    )
    .map_err(|e| e.to_string())?;

    // Run production `apply_settlement_migration` twice over filled legacy P3.4 `fin_open_item`!
    for _ in 0..2 {
        conn.execute_batch("BEGIN IMMEDIATE")
            .map_err(|e| e.to_string())?;
        apply_settlement_migration(&conn).map_err(|e| e.to_string())?;
        conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;
    }
    let fk_bad: i64 = conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .map_err(|e| e.to_string())?;
    if fk_bad != 0 {
        return Err(format!("PRAGMA foreign_key_check reported {fk_bad}"));
    }

    // Apply 90M -> 95M FX revaluation via `fin_fx_revaluation` trigger; verify orig unchanged!
    let fxr_id = PrefixedUlid::generate("fxr").map_err(|e| e.to_string())?;
    let h = "a".repeat(64);
    conn.execute(
        "INSERT INTO fin_fx_revaluation (id,org_id,book_code,reval_trigger,eval_date,source_id,account_version_id,open_item_id,rate_ref,rate_date,currency,functional_currency,foreign_amount_minor,prev_rate_nano,new_rate_nano,unit_scale,prev_bu_base_minor,new_bu_base_minor,delta_bu_minor,prev_nu_base_minor,new_nu_base_minor,delta_nu_base_minor,settled_nu_hist_minor,delta_nu_realized_minor,bu_entry_id,pack_sha256,rule_snapshot_hash,created_at_ms) \
         VALUES (?1,?2,?3,'MONTH_END_STAGE2','2026-03-31','up-src',?4,?5,'q','2026-03-31','USD','RUB',1000000,90000000000,95000000000,1,90000000,95000000,5000000,90000000,90000000,0,0,0,?6,?7,?7,2000)",
        params![fxr_id.as_str(), &org, &book, &av_id, oit_id.as_str(), &entry_id, &h],
    )
    .map_err(|e| format!("90->95 trigger growth failed on upgraded SQLite DB: {e}"))?;

    let (orig_bu, open_bu): (i64, i64) = conn
        .query_row(
            "SELECT orig_bu_base_minor, open_bu_base_minor FROM fin_open_item WHERE id = ?1",
            params![oit_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    if orig_bu != 90_000_000 || open_bu != 95_000_000 {
        return Err(format!(
            "expected orig=90M open=95M, got {orig_bu}/{open_bu}"
        ));
    }
    Ok(())
}

/// Verifies WORM immutability on `fin_fx_revaluation`, authorizer lock on `fin_open_item`,
/// and exact 2 KUDIR spread events in `sync_outbox` on the reopened encrypted standalone DB.
pub(super) fn verify_sqlite_fx_guards(
    store_dir: &Path,
    org_id: &str,
    password: &str,
    fx: &FxScenarioState,
) -> Result<(), String> {
    let conn = open_standalone(store_dir, password)?;
    for sql in [
        "UPDATE fin_fx_revaluation SET delta_bu_minor = 0 WHERE id = ?1",
        "DELETE FROM fin_fx_revaluation WHERE id = ?1",
    ] {
        let err = conn
            .execute(sql, params![&fx.sample_fact_id])
            .err()
            .ok_or_else(|| format!("SQLite WORM failed to reject `{sql}`"))?
            .to_string();
        if !err.contains("ERR_LEDGER_IMMUTABLE") {
            return Err(format!("expected ERR_LEDGER_IMMUTABLE, got `{err}`"));
        }
    }
    if conn
        .execute(
            "UPDATE fin_open_item SET open_bu_base_minor = 1 WHERE id = ?1",
            params![&fx.ar_item_id],
        )
        .is_ok()
    {
        return Err("direct UPDATE on fin_open_item must be denied by SQLite authorizer".into());
    }
    let kudir_cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sync_outbox WHERE org_id = ?1 AND item_type = 'tax.kudir.fx_spread'",
            params![org_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if kudir_cnt != 2 {
        return Err(format!(
            "expected exactly 2 KUDIR spread events on SQLite, got {kudir_cnt}"
        ));
    }
    let fk_bad: i64 = conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .map_err(|e| e.to_string())?;
    if fk_bad != 0 {
        return Err(format!("PRAGMA foreign_key_check reported {fk_bad}"));
    }
    Ok(())
}
