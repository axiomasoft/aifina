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
#[path = "support/vat_rollback.rs"]
mod vat_rollback;

use encrypted_connection::with_encrypted_conn;
use journal_host::*;
#[path = "vat_sqlite_restart/upgrade.rs"]
mod upgrade;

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

    upgrade::reopen_previous_store(&path, &org, async || close_core(reopen(&org).await?).await)
        .await?;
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
        tx.commit().map_err(|e| e.to_string())?;
        conn.execute_batch(aifina_store_sqlite::SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL)
            .map_err(|e| e.to_string())?;
        for owner in [&org, &sib] {
            let lineage = format!("lin_{owner}");
            aifina_store_sqlite::migration_cdc::seed_sqlite_org_authority_and_epoch(
                conn,
                owner.as_str(),
                1,
                &lineage,
                &lineage,
                1,
                1000,
            )?;
        }
        aifina_store_sqlite::migration_cdc::enable_sqlite_cdc_capture_drained(
            conn,
            org.as_str(),
            1000,
        )
    })?;

    let core = reopen(&org).await?;
    let sk = aifina_testkit::license::write_test_axlic_keys(&path)?;
    dispatch_command(
        &core,
        license_envelope(
            &org,
            "upgrade-license",
            aifina_testkit::license::signed_license(&sk)?,
        )?,
    )
    .await?;
    let ev = vat_scenario::exercise(
        callbacks!(dispatch, core, org),
        callbacks!(query, core),
        &rel,
    )
    .await?;
    close_core(core).await?;

    with_encrypted_conn(&path, |conn| {
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        tx.execute_batch(&ev.historic_purchase.registry_sql(&org))
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    })?;
    let request = vat_scenario::rollback::purchase(&ev.filing_unit_id);
    let retry = envelope(&org, request.clone())?;
    vat_rollback::verify(
        &path,
        &org,
        &ev.filing_unit_id,
        &request.idempotency,
        async || {
            let core = reopen(&org).await?;
            let result = dispatch_command(&core, retry.clone()).await;
            shutdown_graceful(&core, 5_000)
                .await
                .map_err(|e| e.to_string())?;
            result
                .map(|r| (r.aggregate_id, r.idempotency_replayed))
                .map_err(|e| e.to_string())
        },
    )
    .await?;

    let core = reopen(&org).await?;
    vat_scenario::verify_after_restart(callbacks!(query, core), &ev).await?;
    ev.historic_purchase
        .complete(
            &callbacks!(dispatch, core, org),
            &mut callbacks!(query, core),
        )
        .await?;
    let expected_rates = ev
        .unallocate_open_advances(
            &callbacks!(dispatch, core, org),
            &mut callbacks!(query, core),
        )
        .await?;
    let rep = dispatch_command(&core, envelope(&org, ev.replay_advance_call.clone())?).await?;
    assert_eq!(
        (rep.aggregate_id, rep.idempotency_replayed),
        (ev.replay_advance_id.clone(), true)
    );
    close_core(core).await?;

    with_encrypted_conn(&path, |conn| {
        let closed: i64 = conn
            .query_row(
                vat_scenario::snapshots::UNELECTED_CLOSE_COUNT,
                [org.as_str()],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(
            closed, 1,
            "reopened Art. 170 snapshot for the unelected 42,000 ppm close"
        );
        for (f, p) in [
            (&ev.filing_unit_id, "2026-Q2"),
            (&ev.filing_unit_2_id, "2026-Q4"),
        ] {
            conn.execute_batch(&fixtures::seal_vat_period_lock_sql(org.as_str(), f, p))
                .map_err(|e| e.to_string())?;
        }
        let mut stmt = conn
            .prepare(vat_scenario::foreign_invoice::EVENT_AMOUNTS)
            .map_err(|e| e.to_string())?;
        let amounts = stmt
            .query_map([org.as_str()], |row| row.get::<_, String>(0))
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(|e| e.to_string())?;
        assert_eq!(amounts, vat_scenario::foreign_invoice::EXPECTED_AMOUNTS);
        Ok(())
    })?;

    let core = reopen(&org).await?;
    ev.unallocate_filed_advance(
        &callbacks!(dispatch, core, org),
        &mut callbacks!(query, core),
    )
    .await?;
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

    with_encrypted_conn(&path, |conn| {
        let mut stmt = conn
            .prepare(vat_scenario::fx_unallocation::INVERSE_RATES)
            .map_err(|e| e.to_string())?;
        let rates = stmt
            .query_map([org.as_str()], |r| r.get::<_, String>(0))
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(|e| e.to_string())?;
        assert_eq!(rates, expected_rates);
        let mut stmt = conn
            .prepare(vat_scenario::fx_unallocation::REBOOKED_RATES)
            .map_err(|e| e.to_string())?;
        let rebooked = stmt
            .query_map([org.as_str()], |r| r.get::<_, String>(0))
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(|e| e.to_string())?;
        assert_eq!(
            rebooked,
            ["RUB/1437/363", "RUB/3055/635", "USD/-50/-11", "USD/50/11"]
        );
        Ok(())
    })?;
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
        ev.historic_purchase.invoice_id(),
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
        let (covered, tables) =
            aifina_store_sqlite::migration_cdc::export_sqlite_snapshot_with_boundary(
                conn,
                org.as_str(),
                &fixtures::RU_VAT_TABLES,
            )?;
        for (tbl, rows) in tables {
            let q = format!(
                "SELECT (SELECT COUNT(*) FROM {tbl} WHERE org_id=?1), (SELECT COUNT(*) FROM {tbl} WHERE org_id=?2)"
            );
            let (own, s): (i64, i64) = conn
                .query_row(&q, [org.as_str(), sib.as_str()], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .map_err(|e| e.to_string())?;
            assert!(own > 0 && s == 0, "{tbl}: own={own} sib={s}");
            assert_eq!(usize::try_from(own).map_err(|e| e.to_string())?, rows.len());
            assert!(rows.iter().all(|r| r["org_id"] == org.as_str()));
            let first = conn
                .query_row(
                    "SELECT cdc_seq FROM sys_migration_cdc_log WHERE org_id=?1 AND table_name=?2
                ORDER BY cdc_seq LIMIT 1",
                    [org.as_str(), &tbl],
                    |r| r.get::<_, i64>(0),
                )
                .map_err(|e| e.to_string())?;
            assert!(covered.contains(&first), "missing CDC boundary for {tbl}");
        }
        Ok(())
    })?;
    Ok(())
}
