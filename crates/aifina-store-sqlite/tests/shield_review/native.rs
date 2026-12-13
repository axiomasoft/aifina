//! Reuse the standalone payment fixture inside the actual encrypted bridge store.
use super::*;
use crate::three_slot_keystore::ThreeSlotKeystoreFile;
use aifina_client_bridge::api::*;
use aifina_testkit::document_scenario::Call;

#[path = "../../../aifina-client-bridge/tests/support/journal_host.rs"]
#[expect(
    dead_code,
    unused_macros,
    reason = "Initialize with a fixed organization and use the full receipt DTO"
)]
mod journal_host;
const PASSWORD: &str = "StoreTesting#2026!";
const KEY: &str = "bank.statement.resolve_shield_incident";

#[tokio::test]
async fn reviewed_order_replays_after_native_restart() -> Result<(), Error> {
    let (root, dir, seal, org, init) = journal_host::initialize_for(ORG.parse()?).await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let store = root.path().join("store");
    let ks = ThreeSlotKeystoreFile::read_from_file(&store.join("standalone.aifina.keystore"))?;
    let bundle = ks.unlock_with_master_password(PASSWORD.as_bytes())?;
    let file = || {
        SqliteLifecycleHost::open(
            store.join("standalone.aifina"),
            &bundle.dek_zeroizing(),
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )
    };
    {
        let host = file()?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        seed(db, &root).await?;
        db.execute_batch(&format!("UPDATE bnk_payment_order_58n SET state='EXPORTED_FOR_HUMAN_SIGN_IN_BANK',external_draft_id='fee',bank_signoff_url='https://bank.example/draft' WHERE org_id='{ORG}';
        INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES('{ORG}','{}','{}','{}','{DAY}','{DAY}');
        INSERT INTO bnk_statement_tx(id,org_id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
        VALUES('{}','{ORG}','{}','{}','{DAY}',100,'RUB',FALSE,'fee',FALSE,'{}',0,'{}:0','POSTED_SETTLED','Bank','7707083893','ИГК {IGK} Commission');
        INSERT INTO treasury_shield_incident(org_id,id,statement_tx_id,reason,category,status) VALUES('{ORG}','{}','{}','UNMATCHED_INSTRUCTION','IGK_EXTERNAL_VIOLATION','OPEN')",
        id("pay",30),id("pay",1),"a".repeat(64),id("pay",31),id("pay",1),id("pay",30),"b".repeat(64),"b".repeat(64),id("pay",32),id("pay",31)))?;
        tx.commit()?;
        host.suspend_or_shutdown(true).await?;
    }
    let mut receipt = None;
    for replay in [false, true] {
        let core = open_local_core(
            dir.clone(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.clone(),
        )
        .await?;
        let review = Call::new(
            KEY,
            "bank-review",
            json!({"incidentId":id("pay",32),"statementTxId":id("pay",31),"reason":"Verified bank confirmation","evidenceRef":id("pay",11)}),
        );
        let result = dispatch_command(&core, journal_host::envelope(&org, review.clone())?).await?;
        if replay {
            let mut changed = review;
            changed.body["reason"] = json!("Amendment");
            let e = dispatch_command(&core, journal_host::envelope(&org, changed)?)
                .await
                .unwrap_err();
            assert_eq!(
                (e.status, e.code.as_str()),
                (409, "aifina.idempotency.payload_mismatch")
            );
        }
        assert_eq!(result.idempotency_replayed, replay);
        assert_eq!(result.aggregate_id, id("pay", 32));
        if let Some(saved) = receipt {
            assert_eq!(result.cmd_receipt_id, saved);
        }
        receipt = Some(result.cmd_receipt_id);
        shutdown_graceful(&core, 5000).await?;
    }
    let host = file()?;
    let tx = host.begin_immediate_write().await?;
    let raw: String = tx.conn()?.query_row(
        "SELECT result_jcs FROM local_cmd_receipt WHERE command_type=?1 AND cmd_receipt_id=?2",
        (KEY, receipt),
        |r| r.get(0),
    )?;
    let audit: Value = serde_json::from_str(&raw)?;
    assert_eq!(audit["status"], "RESOLVED");
    assert_eq!(audit["actorId"], "usr_01J00000000000000000000001");
    assert_eq!(audit["originalReason"], "UNMATCHED_INSTRUCTION");
    assert_eq!(audit["reason"], "Verified bank confirmation");
    assert_eq!(audit["evidenceRef"], id("pay", 11));
    tx.commit()?;
    Ok(())
}
