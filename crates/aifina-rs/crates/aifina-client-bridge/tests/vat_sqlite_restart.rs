//! Encrypted SQLite3MC restart, lock-order parity, FK verification, admitted sibling-org isolation,
//! and frozen P4.1->P4.2 upgrade + reopen E2E.

use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TaxId, canonicalize_jcs_string};
use aifina_testkit::document_scenario::Call;
use aifina_testkit::vat_scenario::{self, books, fixtures};
use serde_json::json;

#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;

use encrypted_connection::with_encrypted_conn;
use journal_host::*;

type TestRes<T = ()> = Result<T, Box<dyn std::error::Error>>;
const PASSWORD: &str = "StoreTesting#2026!";

macro_rules! q_json {
    ($core:expr, $key:expr, $f:expr) => {{
        let j = canonicalize_jcs_string(&$f).map_err(|e| e.to_string())?;
        let raw = query_metadata(&$core, $key.to_owned(), j)
            .await
            .map_err(|e| e.to_string())?;
        serde_json::from_str::<serde_json::Value>(&raw).map_err(|e| e.to_string())
    }};
}

#[tokio::test]
async fn ru_vat_books_stage6v_and_knd_survive_encrypted_restart() -> TestRes {
    let close_core = async |core| -> TestRes {
        shutdown_graceful(&core, 5_000).await?;
        drop(core);
        Ok(())
    };
    let (root, dir, seal, org, init) = initialize().await?;
    close_core(init.core).await?;
    let sib = OrgId::generate();

    let rel = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let path = root.path().join("store");
    with_encrypted_conn(&path, |conn| {
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        for (oid, name) in [(org.as_str(), "RU VAT Org"), (sib.as_str(), "Sibling Org")] {
            tx.execute(
                "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
                 VALUES(?1,1000,?2,'RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",
                [oid, name],
            ).map_err(|e| e.to_string())?;
        }
        tx.execute_batch(&fixtures::seed_ru_vat_sql(&org, &rel, false)?)
            .map_err(|e| e.to_string())?;
        tx.execute_batch(fixtures::rollback_injection_trigger_sql(false))
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    })?;

    let cred = KeystoreUnlockCredential::master_password(PASSWORD.into(), false);
    let reopen = async |target: &OrgId| {
        open_local_core(
            dir.clone(),
            target.to_string(),
            "in_memory_empty_test".into(),
            cred.clone(),
            seal.clone(),
        )
        .await
        .map_err(|e| e.to_string())
    };

    let core = reopen(&org).await?;
    let ev = vat_scenario::exercise(
        callbacks!(dispatch, core, org),
        callbacks!(query, core),
        &rel,
    )
    .await?;
    close_core(core).await?;

    let core = reopen(&org).await?;
    vat_scenario::verify_after_restart(callbacks!(query, core), &ev).await?;
    let rep = dispatch_command(&core, envelope(&org, ev.replay_advance_call.clone())?).await?;
    assert_eq!(
        (rep.aggregate_id, rep.idempotency_replayed),
        (ev.replay_advance_id.clone(), true)
    );
    close_core(core).await?;

    with_encrypted_conn(&path, |conn| {
        for (f, p) in [
            (&ev.filing_unit_id, "2026-Q2"),
            (&ev.filing_unit_2_id, "2026-Q4"),
        ] {
            conn.execute_batch(&fixtures::seal_vat_period_lock_sql(org.as_str(), f, p))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })?;

    let core = reopen(&org).await?;
    books::verify_locked_precedence(&callbacks!(dispatch, core, org), &ev, "sq-lk").await?;
    let add = books::claim_ex(
        "sq-add-sheet-ok",
        &ev.filing_unit_id,
        &ev.partial_cap_invoice_id,
        "2026-Q2",
        200_000,
        json!({"targetSheetKind": "additional_sheet", "claimDate": "2026-06-30"}),
    );
    dispatch_command(&core, envelope(&org, add)?).await?;
    let cap_before = q_json!(
        core,
        "ru.vat.deduction_cap",
        json!({"vatInvoiceId": ev.partial_cap_invoice_id})
    )?;
    let pb_cnt = q_json!(core, "ru.vat.purchase_book", json!({}))?["rows"]
        .as_array()
        .map(Vec::len);
    close_core(core).await?;

    let sib_core = reopen(&sib).await?;
    let sk = aifina_testkit::license::write_test_axlic_keys(&path)?;
    dispatch_command(
        &sib_core,
        license_envelope(
            &sib,
            "sq-sib-lic",
            aifina_testkit::license::signed_license(&sk)?,
        )?,
    )
    .await?;
    books::verify_sibling_isolation(
        &callbacks!(dispatch, sib_core, sib),
        callbacks!(query, sib_core),
        &rel,
        &ev.partial_cap_invoice_id,
        "sq-sib",
    )
    .await?;
    close_core(sib_core).await?;

    let core = reopen(&org).await?;
    assert_eq!(
        q_json!(
            core,
            "ru.vat.deduction_cap",
            json!({"vatInvoiceId": ev.partial_cap_invoice_id})
        )?,
        cap_before
    );
    assert_eq!(
        q_json!(core, "ru.vat.purchase_book", json!({}))?["rows"]
            .as_array()
            .map(Vec::len),
        pb_cnt
    );
    close_core(core).await?;

    with_encrypted_conn(&path, |conn| {
        let src: String = conn
            .query_row(
                "SELECT source_entry_id FROM ru_vat_purchase_book WHERE org_id=?1 LIMIT 1",
                [org.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let t_err = conn.execute(
            "INSERT INTO ru_vat_purchase_book(id,org_id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,vat_invoice_id,seller_party_id,accepted_on_date,currency_code,purchase_gross_minor,deductible_vat_minor,rnpt_trace_jcs,source_entry_id,allocation_key,created_at_ms) \
             VALUES(?1,?2,?3,'2026-Q4','main',0,'01',?4,?5,'2026-10-15','RUB',100000,100000,'[]',?6,'trig-order',3000)",
            [TaxId::generate().as_str(), org.as_str(), ev.filing_unit_2_id.as_str(), ev.partial_cap_invoice_id.as_str(), fixtures::SELLER_PARTY, src.as_str()],
        );
        assert!(
            matches!(t_err, Err(ref e) if e.to_string().contains("ERR_RU_VAT_FILING_UNIT_MISMATCH")),
            "got {t_err:?}"
        );
        let fk_rej = conn.execute(
            "INSERT INTO ru_vat_deduction_cap(id,org_id,vat_invoice_id,currency_code,orig_vat_minor,cum_deducted_minor,window_expires_on,no_partial_split,updated_at_ms) VALUES(?1,?2,?3,'RUB',100,0,'2029-03-31',0,3000)",
            [TaxId::generate().as_str(), sib.as_str(), ev.partial_cap_invoice_id.as_str()],
        );
        assert!(
            matches!(fk_rej, Err(ref e) if e.to_string().contains("FOREIGN KEY")),
            "got {fk_rej:?}"
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| r
                .get::<_, i64>(
                0
            ))
            .map_err(|e| e.to_string())?,
            0
        );
        for tbl in fixtures::RU_VAT_TABLES_7 {
            let q = format!(
                "SELECT (SELECT COUNT(*) FROM {tbl} WHERE org_id=?1), (SELECT COUNT(*) FROM {tbl} WHERE org_id=?2)"
            );
            let (own, s): (i64, i64) = conn
                .query_row(&q, [org.as_str(), sib.as_str()], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .map_err(|e| e.to_string())?;
            assert!(own > 0 && s == 0, "{tbl}: own={own} sib={s}");
        }
        Ok(())
    })?;
    Ok(())
}

#[test]
fn predecessor_to_ru_vat_sqlite_upgrade_preserves_history_and_fks() -> TestRes {
    use aifina_store_sqlite::adapters::ru_vat;
    use aifina_store_sqlite::rusqlite::TransactionBehavior;
    use aifina_store_sqlite::standalone_db_opener::{
        DeviceProfile, SyncProfile, open_hardened_connection,
    };
    use aifina_testkit::tax_history;

    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("predecessor.aifina");
    let key = zeroize::Zeroizing::new([9; 32]);
    let open_db = || {
        open_hardened_connection(
            &db_path,
            &key,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
    };
    let q_ev = |db: &aifina_store_sqlite::rusqlite::Connection, sql: &str| {
        db.prepare(sql)?
            .query_map([], |r| r.get::<_, String>("evidence"))?
            .collect::<Result<Vec<_>, _>>()
    };

    let (mut conn, lock) = open_db()?;
    let (base_ddl, guards_ddl) = fixtures::predecessor_p41_schema(false)?;
    conn.execute_batch(&base_ddl)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(&tax_history::seed(false))?;
    tx.execute_batch(&fixtures::seed_p41_tax_event_history_sql(false))?;
    tx.commit()?;
    conn.execute_batch(&guards_ddl)?;
    let (b_gl, b_p41) = (
        q_ev(&conn, tax_history::EVIDENCE)?,
        q_ev(&conn, fixtures::P41_TAX_EVIDENCE)?,
    );
    assert_eq!((b_gl.len(), b_p41.len()), (2, 1));
    for _ in 0..2 {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ru_vat::migrate(&tx)?;
        tx.commit()?;
    }
    drop((conn, lock));

    let (mut conn2, _lock2) = open_db()?;
    assert_eq!(
        (
            q_ev(&conn2, tax_history::EVIDENCE)?,
            q_ev(&conn2, fixtures::P41_TAX_EVIDENCE)?
        ),
        (b_gl, b_p41)
    );
    assert_eq!(
        conn2.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))?,
        0
    );
    for tbl in fixtures::RU_VAT_TABLES_7 {
        assert_eq!(
            conn2.query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name=?1",
                [tbl],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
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
            "SELECT COUNT(*) FROM pragma_foreign_key_list('{tbl}') WHERE \"table\"='{parent}' AND ((\"from\"='org_id' AND \"to\"='org_id') OR (\"from\"='{col}' AND \"to\"='id'))"
        );
        assert_eq!(
            conn2.query_row(&q, [], |r| r.get::<_, i64>(0))?,
            2,
            "FK {tbl}.{col}->{parent}"
        );
    }
    let tx = conn2.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO ru_vat_invoice(id,org_id,tax_event_id,direction,invoice_kind,number,invoice_date,correction_no,counterparty_id,line_5_payment_docs_jcs,line_5a_shipping_docs_jcs,line_5b_advance_sf_jcs,currency_code,net_minor,vat_minor,gross_minor,no_partial_split,created_at_ms) VALUES(?1,?2,?3,'ISSUED','SHIPMENT_UPD1','P41-MIG-1','2025-12-20',0,?4,'[]','[]','[]','RUB',1000000,200000,1200000,0,2000)",
        [TaxId::generate().as_str(), fixtures::P41_ORG_ID, fixtures::P41_EVENT_ID, fixtures::P41_PARTY_ID],
    )?;
    tx.commit()?;
    Ok(())
}
