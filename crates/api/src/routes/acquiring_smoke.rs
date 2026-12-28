use super::*;
use base64::engine::general_purpose::STANDARD;
use aifina_core::{DocumentId, PrefixedUlid};
use aifina_store_sqlite::rusqlite::Connection;

pub(super) fn install(db: &Connection, org: &OrgId, tenant: &TenantId) -> Result<(), Error> {
    for table in aifina_schema_gen::baseline_table_specs() {
        db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &table,
        )?)?;
    }
    aifina_store_sqlite::adapters::journal::apply_journal_migration(db)?;
    aifina_store_sqlite::adapters::settlement::apply_settlement_migration(db)?;
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,0,'test','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[org.as_str(),tenant.as_str()])?;
    accounts(
        db,
        org,
        &["51", "57.03", "91.02", "76.09", "76.02", "90.01.1"],
    )
}

pub(super) fn accounts(db: &Connection, org: &OrgId, codes: &[&str]) -> Result<(), Error> {
    for book in ["RSBU", "MGMT"] {
        for &code in codes {
            let id = aifina_core::AccountId::generate();
            db.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,1,?3,?4,'active','RUB','2026-01-01')",[org.as_str(),id.as_str(),code,book])?;
            db.execute("INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES(?1,?2,1,?3,?4,'balance','active',TRUE,'{}','/','2026-01-01',1)",[org.as_str(),PrefixedUlid::generate("acv")?.as_str(),id.as_str(),code])?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn acquiring_provisional_final_and_replay() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let import = PaymentId::generate();
    let statement = PaymentId::generate();
    db.execute("INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES(?1,?2,?3,?4,'2026-04-13','2026-04-13')",[f.org.as_str(),import.as_str(),f.account.as_str(),&"a".repeat(64)])?;
    db.execute("INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose) VALUES(?1,?2,?3,?4,'2026-04-13',930,'RUB',TRUE,FALSE,?5,0,'bank-42','POSTED_SETTLED','Bank','','Settlement')",[f.org.as_str(),statement.as_str(),f.account.as_str(),import.as_str(),&"b".repeat(64)])?;
    tx.commit()?;
    let money = |n: i64| json!({"minor":n.to_string(),"currency":"RUB"});
    let base = json!({"accountId":f.account,"settlementTxId":statement});
    let mut cmd = base.clone();
    cmd["receipts"] = json!([{"id":DocumentId::generate(),"shiftId":DocumentId::generate(),"gross":money(1000),"expectedNet":money(930),"networkId":"001","closedOn":"2026-04-10"}]);
    let send = async |body: &Value, key: &str| -> Result<Value, Error> {
        let (status, result) = call_with_key(
            &f.app,
            "/api/v1/bank/acquiring/reconcile",
            Some(body),
            "",
            key,
        )
        .await?;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&result));
        Ok(serde_json::from_slice::<Value>(&result)?["data"].clone())
    };
    let provisional = send(&cmd, "acquiring-provisional-01").await?;
    assert_eq!(provisional["status"], "SUBSET_SUM_PROVISIONAL");
    let mut final_cmd = base;
    let file = "settlement_date,slip_id,network_id,gross_minor,fee_minor,currency,is_sbp\n2026-04-13,slip-1,001,1000,30,RUB,true\n";
    final_cmd["file"] = json!({"format":"CSV","fileBase64":STANDARD.encode(file)});
    // 1000 - 10 - 8 + 5 - 40 + 10 + 7 - 4 - 30 = 930.
    final_cmd["adjustments"] = json!({"refunds":money(10),"chargebacks":money(8),"representments":money(5),"reserveHold":money(40),"reserveRelease":money(10),"carryIn":money(7),"carryOut":money(4)});
    let settled = send(&final_cmd, "acquiring-registry-01").await?;
    assert_eq!(settled["status"], "RECONCILED");
    assert_eq!(settled["aggregateId"], provisional["aggregateId"]);
    assert_eq!(settled["journalEntryId"], provisional["journalEntryId"]);
    assert_eq!(settled["payout"], money(930));
    assert_eq!(settled["fee"], money(30));
    assert_eq!(settled["feeVat"], money(0));
    assert_eq!(send(&final_cmd, "acquiring-registry-02").await?, settled);
    let path = format!(
        "/api/v1/bank/acquiring/batches/{}",
        settled["aggregateId"].as_str().ok_or("missing batch ID")?
    );
    let (status, raw) = call(&f.app, &path, None, "").await?;
    assert_eq!(status, 200);
    assert_eq!(serde_json::from_slice::<Value>(&raw)?["data"], settled);
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let bank:i64=db.query_row("SELECT count(*) FROM fin_journal_corr_pair p JOIN fin_account_version d ON d.org_id=p.org_id AND d.id=p.debit_account_ver_id JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id JOIN fin_entry_seal s ON s.org_id=p.org_id AND s.entry_id=p.entry_id WHERE p.org_id=?1 AND p.book_code='RSBU' AND d.code='51' AND c.code='57.03' AND p.base_amount_minor=930",[f.org.as_str()],|r|r.get(0))?;
    assert_eq!(bank, 1);
    assert_eq!(db.query_row("SELECT count(*) FROM bnk_acquiring_slip WHERE org_id=?1 AND gross_minor=1000 AND fee_gross_minor=30 AND fee_vat_minor=0",[f.org.as_str()],|r|r.get::<_,i64>(0))?,1);
    Ok(())
}

#[path = "asset_smoke.rs"]
mod assets;
