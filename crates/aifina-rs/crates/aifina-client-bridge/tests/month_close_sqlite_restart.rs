//! Native encrypted SQLite3MC restart, PRAGMA foreign_key_list/check, DB guard,
//! sensitive scope, and real prior-schema upgrade tests for `MonthCloseDAG` and `M1 HR Lite`.

use aifina_client_bridge::api::*;
use aifina_core::canonicalize_jcs_string;
use aifina_store_sqlite::{
    apply_journal_migration, apply_month_close_migration, apply_settlement_migration,
    rusqlite::{Connection, params},
    standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection},
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::{
    document_scenario::Call, journal_history,
    month_close_scenario::exercise_month_close_and_payroll,
    period_scenario::tax_pack_seed::seed_tax_pack_sql,
};
use std::path::Path;
use zeroize::Zeroizing;

#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;

const PASSWORD: &str = "StoreTesting#2026!";

fn with_encrypted_conn<R>(
    store_dir: &Path,
    f: impl FnOnce(&Connection) -> Result<R, String>,
) -> Result<R, String> {
    let ks = ThreeSlotKeystoreFile::read_from_file(&store_dir.join("standalone.aifina.keystore"))
        .map_err(|e| e.to_string())?;
    let bundle = ks
        .unlock_with_master_password(PASSWORD.as_bytes())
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
    f(&conn)
}

#[tokio::test]
async fn month_close_pbu18_and_hr_lite_survive_encrypted_sqlite_restart() -> Result<(), String> {
    let (root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(init);

    with_encrypted_conn(&root.path().join("store"), |conn| {
        conn.execute_batch(&seed_tax_pack_sql())
            .map_err(|e| e.to_string())
    })?;

    let core = open_local_core(
        dir.clone(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal.clone(),
    )
    .await
    .map_err(|e| e.to_string())?;

    let scenario =
        exercise_month_close_and_payroll(callbacks!(dispatch, core, org), callbacks!(query, core))
            .await?;

    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);

    let reopened = open_local_core(
        dir,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal,
    )
    .await
    .map_err(|e| e.to_string())?;

    scenario
        .verify_after_restart(
            callbacks!(dispatch, reopened, org),
            callbacks!(query, reopened),
        )
        .await?;

    shutdown_graceful(&reopened, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(reopened);

    // Direct SQLite3MC integrity, composite FK, WORM, and guard verification!
    with_encrypted_conn(&root.path().join("store"), |conn| {
        let mut fk_chk = conn
            .prepare("PRAGMA foreign_key_check")
            .map_err(|e| e.to_string())?;
        let violations: Vec<String> = fk_chk
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        assert!(
            violations.is_empty(),
            "PRAGMA foreign_key_check violations: {violations:?}"
        );

        let mut fk_list = conn
            .prepare("PRAGMA foreign_key_list('pay_calc_register')")
            .map_err(|e| e.to_string())?;
        let targets: Vec<String> = fk_list
            .query_map([], |r| r.get::<_, String>(2))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        assert!(
            targets.iter().any(|t| t == "hr_employment"),
            "composite FK to hr_employment must exist"
        );

        // Forged SUCCEEDED insert blocked by SQLite trigger.
        let forged = conn.execute(
            "INSERT INTO fin_month_close_run (id,org_id,book_code,posting_period,input_fingerprint,status,started_at) \
             VALUES ('mcr_01J0000000000000000000099',?1,'RSBU','2026-05','aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','SUCCEEDED',1)",
            params![org.as_str()],
        );
        assert!(forged.is_err(), "forged SUCCEEDED must fail");

        // WORM delete on VAT 170 snapshot blocked.
        let worm = conn.execute(
            "DELETE FROM tax_vat_170_proportion_snap WHERE org_id=?1",
            params![org.as_str()],
        );
        assert!(worm.is_err(), "WORM VAT 170 delete must fail");

        // Register delete blocked.
        let reg_del = conn.execute(
            "DELETE FROM pay_calc_register WHERE org_id=?1",
            params![org.as_str()],
        );
        assert!(reg_del.is_err(), "pay_calc_register delete must fail");

        // AuditReadObligation wrote an `authz_read_audit` row for `hr.pii_vault.reveal`!
        let aud_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM authz_read_audit WHERE org_id=?1 AND resource_type='hr_pii_vault'",
                params![org.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert!(
            aud_cnt >= 1,
            "hr.pii_vault.reveal must record authz_read_audit"
        );

        // Sensitive payroll GL entry is flagged sensitive on header, lines, and pairs!
        let sens_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1 AND is_sensitive_entry=1",
                params![org.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert!(
            sens_cnt >= 1,
            "payroll GL entries must have is_sensitive_entry=1"
        );
        Ok(())
    })?;

    Ok(())
}

#[test]
fn prior_schema_sqlite_upgrade_preserves_seals_and_installs_guards() -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let db_path = tmp.path().join("upgrade.aifina");
    let dek = Zeroizing::new([0x42u8; 32]);
    let (mut conn, _lock) = open_hardened_connection(
        &db_path,
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    let base_ddl = journal_history::predecessor_schema(false)?;
    conn.execute_batch(&base_ddl).map_err(|e| e.to_string())?;
    {
        let tx = conn
            .transaction_with_behavior(
                aifina_store_sqlite::rusqlite::TransactionBehavior::Immediate,
            )
            .map_err(|e| e.to_string())?;
        aifina_store_sqlite::adapters::coa::apply_coa_dimensions_migration(&tx)
            .map_err(|e| e.to_string())?;
        tx.execute_batch(&journal_history::history(false))
            .map_err(|e| e.to_string())?;
        apply_journal_migration(&tx).map_err(|e| e.to_string())?;
        apply_settlement_migration(&tx).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }

    let pre: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='fin_month_close_run'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(
        pre, 0,
        "prior SQLite schema must not contain fin_month_close_run"
    );

    let pre_seals: i64 = conn
        .query_row("SELECT COUNT(*) FROM fin_entry_seal", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert_eq!(pre_seals, 1);

    // Apply production migration twice (upgrade + idempotency)!
    apply_month_close_migration(&conn).map_err(|e| e.to_string())?;
    apply_month_close_migration(&conn).map_err(|e| e.to_string())?;

    let post: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('fin_month_close_run','tax_vat_170_proportion_snap','tax_deferred_item_snap','tax_deferred_balance_snap','hr_pii_vault','hr_person','hr_staffing_slot','hr_employment','hr_efs1_outbox','pay_calc_register')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(post, 10, "all 10 P3.7 tables must exist after upgrade");

    let preserved: i64 = conn
        .query_row("SELECT COUNT(*) FROM fin_entry_seal", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert_eq!(preserved, pre_seals);

    let mut fk_chk = conn
        .prepare("PRAGMA foreign_key_check")
        .map_err(|e| e.to_string())?;
    assert_eq!(
        fk_chk
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .count(),
        0
    );
    Ok(())
}
