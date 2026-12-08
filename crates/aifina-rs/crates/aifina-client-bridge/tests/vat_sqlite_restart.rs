//! Encrypted SQLite3MC restart, period-lock parity, FK verification, org isolation, and P4.1->P4.2 upgrade E2E.

use aifina_client_bridge::api::*;
use aifina_core::canonicalize_jcs_string;
use aifina_testkit::document_scenario::Call;
use aifina_testkit::vat_scenario::{self, fixtures};
use serde_json::json;

#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;

use encrypted_connection::with_encrypted_conn;
use journal_host::*;

const PASSWORD: &str = "StoreTesting#2026!";

#[tokio::test]
async fn ru_vat_books_stage6v_and_knd_survive_encrypted_restart() -> Result<(), String> {
    let close_core = async |core| {
        shutdown_graceful(&core, 5_000)
            .await
            .map_err(|e| e.to_string())?;
        drop(core);
        Ok::<(), String>(())
    };
    let (root, dir, seal, org, init) = initialize().await?;
    close_core(init.core).await?;

    let rel = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let path = root.path().join("store");
    with_encrypted_conn(&path, |conn| {
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
             VALUES(?1,1000,'RU VAT Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",
            [org.as_str()],
        )
        .map_err(|e| e.to_string())?;
        tx.execute_batch(&fixtures::seed_ru_vat_sql(&org, &rel, false)?)
            .map_err(|e| e.to_string())?;
        tx.execute_batch(fixtures::rollback_injection_trigger_sql(false))
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    })?;

    let cred = KeystoreUnlockCredential::master_password(PASSWORD.into(), false);
    let reopen = async || {
        open_local_core(
            dir.clone(),
            org.to_string(),
            "in_memory_empty_test".into(),
            cred.clone(),
            seal.clone(),
        )
        .await
        .map_err(|e| e.to_string())
    };

    let core = reopen().await?;
    let ev = vat_scenario::exercise(
        callbacks!(dispatch, core, org),
        callbacks!(query, core),
        &rel,
    )
    .await?;
    close_core(core).await?;

    // Reopen the SAME encrypted SQLite3MC store with the SAME password & verify every view + replay.
    let core = reopen().await?;
    vat_scenario::verify_after_restart(callbacks!(query, core), &ev).await?;
    let replay = dispatch_command(&core, envelope(&org, ev.replay_advance_call.clone())?)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        (replay.aggregate_id, replay.idempotency_replayed),
        (ev.replay_advance_id.clone(), true),
        "post-restart idempotent replay must return original invoice ID"
    );

    // Seal 2026-Q2 as FILED_LOCKED, then verify combined locked+too-early returns 409 period_locked
    // while additional_sheet succeeds.
    close_core(core).await?;
    with_encrypted_conn(&path, |conn| {
        conn.execute(
            "UPDATE tax_period_lock SET lock_status='FILED_LOCKED', locked_at_ms=2000 \
             WHERE org_id=?1 AND filing_unit_id=?2 AND reporting_period='2026-Q2'",
            [org.as_str(), ev.filing_unit_id.as_str()],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    })?;

    let core = reopen().await?;
    let locked_early = dispatch_command(
        &core,
        envelope(
            &org,
            Call::new(
                "ru.vat.purchase_book.claim",
                "sq-locked-early-409",
                json!({
                    "filingUnitId": ev.filing_unit_id,
                    "vatInvoiceId": ev.partial_cap_invoice_id,
                    "originKind": "STANDARD_PURCHASE",
                    "titleTransferDate": "2026-07-05",
                    "physicalReceiptDate": "2026-07-10",
                    "sfReceivedAtMs": 1_783_728_000_000_i64,
                    "orgTzOffsetMinutes": 0,
                    "targetVatPeriod": "2026-Q2",
                    "targetSheetKind": "main",
                    "claimDate": "2026-06-30",
                    "claimVat": {"currency": "RUB", "minor": "100000"},
                    "vatRateCode": "22",
                    "kvoCode": "01",
                    "sourceEntryId": ev.source_entry_id,
                    "allocationKey": "locked-main-deny"
                }),
            ),
        )?,
    )
    .await
    .map_err(|e| e.to_string());
    assert!(
        matches!(locked_early, Err(ref e) if e.contains("aifina.tax.period_locked")),
        "combined locked+too-early must return 409 period_locked, got {locked_early:?}"
    );
    dispatch_command(
        &core,
        envelope(
            &org,
            Call::new(
                "ru.vat.purchase_book.claim",
                "sq-add-sheet-ok",
                json!({
                    "filingUnitId": ev.filing_unit_id,
                    "vatInvoiceId": ev.partial_cap_invoice_id,
                    "originKind": "STANDARD_PURCHASE",
                    "titleTransferDate": "2026-03-31",
                    "physicalReceiptDate": "2026-03-31",
                    "sfReceivedAtMs": 1_777_152_600_000_i64,
                    "orgTzOffsetMinutes": 0,
                    "targetVatPeriod": "2026-Q2",
                    "targetSheetKind": "additional_sheet",
                    "claimDate": "2026-06-30",
                    "claimVat": {"currency": "RUB", "minor": "200000"},
                    "vatRateCode": "22",
                    "kvoCode": "01",
                    "sourceEntryId": ev.source_entry_id,
                    "allocationKey": "add-sheet-1"
                }),
            ),
        )?,
    )
    .await
    .map_err(|e| e.to_string())?;

    // Cross-org isolation: foreign org cannot dispatch or see any rows.
    let foreign_org = aifina_core::OrgId::generate();
    assert!(
        dispatch_command(
            &core,
            envelope(&foreign_org, ev.replay_advance_call.clone())?
        )
        .await
        .is_err()
    );
    close_core(core).await?;

    // Verify zero FK violations & zero rows visible to foreign_org across all 7 ru_vat_* tables.
    with_encrypted_conn(&path, |conn| {
        let fks: i64 = conn
            .query_row(
                "SELECT COUNT(*) AS n FROM pragma_foreign_key_check",
                [],
                |r| r.get("n"),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(fks, 0, "foreign_key_check must be empty");
        for tbl in fixtures::RU_VAT_TABLES_7 {
            let q = format!(
                "SELECT (SELECT COUNT(*) FROM {tbl} WHERE org_id=?1) AS own, \
                        (SELECT COUNT(*) FROM {tbl} WHERE org_id=?2) AS foreign_cnt"
            );
            let (own, foreign_cnt): (i64, i64) = conn
                .query_row(&q, [org.as_str(), foreign_org.as_str()], |r| {
                    Ok((r.get("own")?, r.get("foreign_cnt")?))
                })
                .map_err(|e| e.to_string())?;
            assert!(
                own > 0 && foreign_cnt == 0,
                "{tbl}: own={own} foreign={foreign_cnt}"
            );
        }
        Ok(())
    })?;
    Ok(())
}

#[test]
fn predecessor_to_ru_vat_sqlite_upgrade_preserves_history_and_fks()
-> Result<(), Box<dyn std::error::Error>> {
    use aifina_store_sqlite::adapters::ru_vat;
    use aifina_store_sqlite::rusqlite::TransactionBehavior;
    use aifina_store_sqlite::standalone_db_opener::{
        DeviceProfile, SyncProfile, open_hardened_connection,
    };
    use aifina_testkit::tax_history;

    let dir = tempfile::tempdir()?;
    let key = zeroize::Zeroizing::new([9; 32]);
    let (mut conn, _lock) = open_hardened_connection(
        &dir.path().join("predecessor.aifina"),
        &key,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )?;
    conn.execute_batch(&fixtures::predecessor_tax_schema(false)?)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(&tax_history::seed(false))?;
    tx.commit()?;

    let evidence = |db: &aifina_store_sqlite::rusqlite::Connection| {
        db.prepare(tax_history::EVIDENCE)?
            .query_map([], |r| r.get::<_, String>("evidence"))?
            .collect::<Result<Vec<_>, _>>()
    };
    let before = evidence(&conn)?;
    assert_eq!(before.len(), 2);

    for _ in 0..2 {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ru_vat::migrate(&tx)?;
        assert_eq!(evidence(&tx)?, before);
        let fk_err: i64 =
            tx.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })?;
        assert_eq!(fk_err, 0);
        for tbl in fixtures::RU_VAT_TABLES_7 {
            let exists: i64 = tx.query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name=?1",
                [tbl],
                |r| r.get(0),
            )?;
            assert_eq!(exists, 1, "missing upgraded table {tbl}");
        }
        for (tbl, parent, col) in [
            ("ru_vat_invoice", "tax_event", "tax_event_id"),
            ("ru_vat_purchase_book", "ru_vat_invoice", "vat_invoice_id"),
            ("ru_vat_sales_book", "tax_filing_unit", "filing_unit_id"),
            ("ru_vat_deduction_cap", "ru_vat_invoice", "vat_invoice_id"),
            ("ru_vat_advance_ledger", "ru_vat_invoice", "vat_invoice_id"),
            (
                "ru_vat_separate_prop",
                "tax_vat_170_proportion_snap",
                "stage_6v_snap_id",
            ),
        ] {
            let q = format!(
                "SELECT COUNT(*) FROM pragma_foreign_key_list('{tbl}') \
                 WHERE \"table\"='{parent}' AND ((\"from\"='org_id' AND \"to\"='org_id') OR (\"from\"='{col}' AND \"to\"='id'))"
            );
            let n: i64 = tx.query_row(&q, [], |r| r.get(0))?;
            assert_eq!(n, 2, "missing composite FK {tbl}.{col} -> {parent}");
        }
        tx.commit()?;
    }
    Ok(())
}
