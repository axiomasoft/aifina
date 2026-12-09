//! Exercise the real native receipt and query paths on a temporary encrypted database.
use super::journal_host::{envelope, initialize};
use aifina_core::{PrefixedUlid, canonicalize_jcs_string};
use aifina_migration::{opening::*, posting::seven_subledgers_seeder::Subledger};
use aifina_ports::{CustodyBlobRef, FileCustodyPort};
use aifina_testkit::{document_scenario::Call, journal_fixture::cash_and_receivable_accounts};
use serde_json::{Value, json};
#[tokio::test]
async fn migration_wiring_smoke_opening_and_revision() -> Result<(), Box<dyn std::error::Error>> {
    let (_root, _dir, _seal, org, init) = initialize().await?;
    let engine = &init.core.engine;
    let tx = engine.host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    let ctx = engine.local_tenant_context(aifina_core::CommandReceiptId::generate())?;
    conn.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",(org.as_str(),ctx.tenant_id.as_str()))?;
    let currency = "RUB".to_owned();
    let batch = PrefixedUlid::generate("imp")?;
    let run = PrefixedUlid::generate("mig")?;
    let donor = PrefixedUlid::generate("src")?;
    let status: std::collections::BTreeMap<_, _> = Subledger::ALL
        .iter()
        .map(|r| (r.role(), "EXTRACTED"))
        .collect();
    conn.execute("INSERT INTO imp_batch(id,org_id,created_at,source,status,total_rows,donor_profile_jcs) VALUES(?1,?2,0,'afmig','STAGED',3,?3)",(batch.as_str(),org.as_str(),canonicalize_jcs_string(&("ACCOUNTING_SINGLE",Value::Null,status))?))?;
    let money = |n: i64| json!({"currency":currency,"minor":n.to_string()});
    for (code, dr, cr) in [("51", 10000, 0), ("84", 0, 10000)] {
        let raw = json!({"role":"CONTROL_OSV","account":code,"analytical":false,"balances":{"closing":[money(dr),money(cr)]}});
        conn.execute("INSERT INTO imp_row(id,org_id,created_at,batch_id,raw,dedup_hash,is_sensitive) VALUES(?1,?2,0,?3,?4,?5,FALSE)",(PrefixedUlid::generate("imr")?.as_str(),org.as_str(),batch.as_str(),canonicalize_jcs_string(&raw)?,aifina_core::jcs_sha256_hex(&raw)?))?;
    }
    let seed = PrefixedUlid::generate("imr")?;
    let tax = Subledger::TaxEquity.role();
    conn.execute("INSERT INTO imp_row(id,org_id,created_at,batch_id,raw,dedup_hash,is_sensitive) VALUES(?1,?2,0,?3,?4,?5,FALSE)",(seed.as_str(),org.as_str(),batch.as_str(),canonicalize_jcs_string(&json!({"role":tax}))?,aifina_core::jcs_sha256_hex(&seed)?))?;
    let sql = cash_and_receivable_accounts(org.as_str(), &currency).replace("'62'", "'84'");
    conn.execute_batch(&sql)?;
    let bridge_id = PrefixedUlid::generate("acc")?;
    conn.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,0,'000.BAL','SHARED','suspense',?3,'2026-01-01')",(org.as_str(),bridge_id.as_str(),&currency))?;
    conn.execute("INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES(?1,?2,0,?3,'000.BAL','balance','suspense',TRUE,'{}','/','2026-01-01',0)",(org.as_str(),PrefixedUlid::generate("acv")?.as_str(),bridge_id.as_str()))?;
    tx.commit()?;
    let send = async |key: &'static str, idem: &str, body: Value| {
        crate::api::dispatch_command(
            &init.core,
            envelope(
                &org,
                Call::new(key, &format!("migration-smoke-{idem}"), body),
            )?,
        )
        .await
        .map_err(|e| e.to_string())
    };
    let read = async |key: &str, filters: Value| -> Result<Value, Box<dyn std::error::Error>> {
        let raw =
            crate::api::query_metadata(&init.core, key.into(), canonicalize_jcs_string(&filters)?)
                .await?;
        Ok(serde_json::from_str(&raw)?)
    };
    let page = read(REPORT, json!({"batchId":batch})).await?;
    assert_eq!(page["rows"].as_array().map(Vec::len), Some(3));
    let selector = json!({"runId":run});
    assert!(send(OPEN, "unconfirmed", selector.clone()).await.is_err());
    send(CONFIRM,"review",json!({"runId":run,"donorId":donor,"batchId":batch,"cutoffDate":"2026-03-01","currency":currency,"mappings":{"51":{"target":"51","sourceClass":"CurrentAsset","targetClass":"CurrentAsset"},"84":{"target":"84","sourceClass":"Equity","targetClass":"Equity"}},"seeds":{(tax):[{"rowId":seed,"account":"84","debit":money(0),"credit":money(10000),"detail":{"kind":"tax_ytd","metric":"opening_equity"}}]}})).await?;
    send(OPEN, "opening", selector.clone()).await?;
    assert!(
        send(OPEN, "opening", selector.clone())
            .await?
            .idempotency_replayed
    );
    let report = read(REPORT, selector).await?;
    let result = &report["result"];
    for gate in ["gate1", "gate2", "gate3"] {
        assert_eq!(result["evidence"]["gates"][gate]["passed"], true);
    }
    for (key, prefix) in [("jcs", b"{".as_slice()), ("pdf", b"%PDF-")] {
        let bytes = engine
            .cas
            .get_blob_stream(
                &org,
                &CustodyBlobRef(
                    result[key]
                        .as_str()
                        .ok_or("missing custody reference")?
                        .into(),
                ),
                None,
                None,
            )
            .await?;
        assert!(bytes.starts_with(prefix));
    }
    let doc = PrefixedUlid::generate("doc")?;
    for (idem, amount) in [("first", 100000), ("edit", 80000), ("repeat", 80000)] {
        send(SYNC,idem,json!({"runId":run,"documentId":doc,"date":"2026-03-15","entry":{"debit":"51","credit":"84","amount":money(amount)}})).await?;
    }
    let diff = read(
        DIFF,
        json!({"runId":run,"documentId":doc,"expected":money(80000)}),
    )
    .await?;
    assert_eq!(diff, json!({"difference":money(0),"turnover":money(80000)}));
    let tx = engine.host.begin_immediate_write().await?;
    let tally = |sql: &str| {
        tx.conn()?
            .query_row(sql, [org.as_str()], |r| r.get::<_, i64>(0))
            .map_err(|e| {
                aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
            })
    };
    assert_eq!(
        tally("SELECT COUNT(*) FROM imp_subledger_opening WHERE org_id=?1")?,
        7
    );
    assert_eq!(
        tally(
            "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1 AND storno_mode='red_negative'"
        )?,
        2
    );
    assert_eq!(
        tally("SELECT COUNT(*) FROM imp_doc_sync_state WHERE org_id=?1")?,
        2
    );
    assert_eq!(
        tally(
            "SELECT value_minor FROM tax_payer_state WHERE org_id=?1 AND metric_key='opening_equity'"
        )?,
        10000
    );
    Ok(())
}
