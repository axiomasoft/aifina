use super::journal_host::{envelope, initialize};
use aifina_core::{PrefixedUlid, canonicalize_jcs_string};
use aifina_migration::{
    opening::{CONFIRM, OPEN, REPORT},
    posting::seven_subledgers_seeder::Subledger,
};
use aifina_testkit::document_scenario::Call;
use serde_json::{Value, json};

#[tokio::test]
async fn unbalanced_import_records_suspense_and_rejects_close()
-> Result<(), Box<dyn std::error::Error>> {
    let (_root, _db, _seal, org, init) = initialize().await?;
    let send = async |key: &'static str, body: Value| {
        crate::api::dispatch_command(
            &init.core,
            envelope(
                &org,
                Call::new(key, &format!("migration-proof-{key}"), body),
            )?,
        )
        .await
        .map_err(|p| p.to_string())
    };
    send(
        "onboarding.start",
        json!({"branch":"migration","persona":"owner"}),
    )
    .await?;
    let host = &init.core.engine.host;
    let tx = host.begin_immediate_write().await?;
    let batch = PrefixedUlid::generate("imp")?;
    let status: std::collections::BTreeMap<_, _> = Subledger::ALL
        .iter()
        .map(|k| (k.role(), "NOT_APPLICABLE"))
        .collect();
    tx.conn()?.execute("INSERT INTO imp_batch(id,org_id,created_at,source,status,total_rows,donor_profile_jcs) VALUES(?1,?2,0,'afmig','STAGED',1,?3)",(batch.as_str(),org.as_str(),canonicalize_jcs_string(&("ACCOUNTING_SINGLE",Value::Null,status))?))?;
    let raw = json!({"role":"CONTROL_OSV","account":"51","analytical":false,"balances":{"closing":[{"minor":"1432050","currency":"RUB"},{"minor":"0","currency":"RUB"}]}});
    tx.conn()?.execute("INSERT INTO imp_row(id,org_id,created_at,batch_id,raw,dedup_hash,is_sensitive) VALUES(?1,?2,0,?3,?4,?5,FALSE)",(PrefixedUlid::generate("imr")?.as_str(),org.as_str(),batch.as_str(),canonicalize_jcs_string(&raw)?,aifina_core::jcs_sha256_hex(&raw)?))?;
    tx.commit()?;
    let run = PrefixedUlid::generate("mig")?;
    send(CONFIRM,json!({"batchId":batch,"runId":run,"donorId":PrefixedUlid::generate("src")?,"cutoffDate":"2026-03-01","currency":"RUB","mappings":{"51":{"target":"51","sourceClass":"CurrentAsset","targetClass":"CurrentAsset"}},"seeds":{}})).await?;
    send(OPEN, json!({"runId":run})).await?;
    let raw = crate::api::query_metadata(
        &init.core,
        REPORT.into(),
        canonicalize_jcs_string(&json!({"runId":run}))?,
    )
    .await?;
    let report: Value = serde_json::from_str(&raw)?;
    assert_eq!(report["status"], "BLOCKED");
    let facts = &report["result"]["evidence"];
    assert_eq!(facts["gates"]["gate1"]["passed"], false);
    assert_eq!(facts["periodCloseBlocker"]["role"], "MigrationSuspense");
    assert_eq!(
        facts["periodCloseBlocker"]["delta"],
        json!({"minor":"-1432050","currency":"RUB"})
    );
    let tx = host.begin_immediate_write().await?;
    let amount:i64=tx.conn()?.query_row("SELECT l.base_amount_minor FROM fin_journal_line l JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id WHERE l.org_id=?1 AND l.side='credit' AND v.code=?2",(org.as_str(),facts["periodCloseBlocker"]["account"].as_str()),|r|r.get(0))?;
    assert_eq!(amount, 1432050);
    let error=tx.conn()?.execute("INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES(?1,'MGMT','2026-02','HARD_CLOSED',1,'operator',1)",[org.as_str()]).unwrap_err();
    assert_eq!(error.to_string(), "MIG_GATE1_BLOCKED");
    Ok(())
}
