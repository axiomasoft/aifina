//! Run both annual statement commands through the native encrypted host.
use super::journal_host::{envelope, initialize};
use crate::api::dispatch_command;
use aifina_core::{CommandReceiptId, JournalEntryId, TaxId};
use aifina_ports::{CommandEnvelope, FileCustodyPort};
use aifina_store_sqlite::engines::bfo;
use aifina_testkit::{
    document_scenario::Call,
    journal_fixture::{
        CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
    },
    vat_scenario::fixtures::{P41_ORG_ID, seed_p41_tax_event_history_sql},
};
use serde_json::json;

#[tokio::test]
async fn bfo_native_generate_hold_seal_and_reopen() -> Result<(), Box<dyn std::error::Error>> {
    let (_root, _dir, _seal, org, init) = initialize().await?;
    let engine = &init.core.engine;
    let ctx = engine.local_tenant_context(CommandReceiptId::generate())?;
    let tx = engine.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let settings = json!({"bfo":{"inn":"7701234567","kpp":"770101001","address":"Москва","authority":"7701","okopf":"12300","okfs":"16","surname":"Иванов","givenName":"Иван","mandatoryAudit":false}});
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Тест & Ко','RU','RUB','LEGAL_ENTITY',1,'ACTIVE',?3)",(org.as_str(),ctx.tenant_id.as_str(),settings.to_string()))?;
    // Reuse the filing-unit chain from the tax migration fixture.
    let seed = seed_p41_tax_event_history_sql(false)
        .replace(P41_ORG_ID, org.as_str())
        .replace("ten_01J00000000000000000000001", ctx.tenant_id.as_str());
    for sql in seed.lines().filter(|l| {
        [
            "tax_jurisdiction",
            "regc_package",
            "tax_pack_install",
            "tax_regime",
            "tax_filing_unit",
        ]
        .iter()
        .any(|t| l.starts_with(&format!("INSERT INTO {t}(")))
    }) {
        db.execute_batch(sql)?;
    }
    let unit = "tax_01J00000000000000000000412";
    db.execute("INSERT INTO tax_period_lock(id,org_id,filing_unit_id,reporting_period,period_start,period_end,lock_status,pack_sha256,rule_snapshot_hash) VALUES(?1,?2,?3,'2026','2026-01-01','2026-12-31','OPEN',?4,?4)",(TaxId::generate().as_str(),org.as_str(),unit,"1".repeat(64)))?;
    db.execute_batch(&cash_and_receivable_accounts(org.as_str(), "RUB").replace("'62'", "'80'"))?;
    let entry = JournalEntryId::generate();
    let mut posting = JournalFixture::new(
        org.as_str(),
        ctx.actor_id.as_str(),
        entry.as_str(),
        "2026-01-12",
        CASH_VERSION,
        RECEIVABLE_VERSION,
    );
    posting.statutory = true;
    posting.amount = 725_000;
    db.execute_batch(&posting.sql()?.complete())?;
    for month in 1..=12 {
        db.execute("INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
                    VALUES(?1,'RSBU',?2,'OPEN',1,?3,1) ON CONFLICT(org_id,book_code,period_id) DO NOTHING",
                   (org.as_str(), format!("2026-{month:02}"), ctx.actor_id.as_str()))?;
    }
    for (old, next) in [("OPEN", "SOFT_CLOSED"), ("SOFT_CLOSED", "HARD_CLOSED")] {
        db.execute("UPDATE fin_period_lock SET lock_status=?1,lock_epoch=lock_epoch+1
                    WHERE org_id=?2 AND book_code='RSBU' AND period_id BETWEEN '2026-01' AND '2026-12' AND lock_status=?3",
                   (next, org.as_str(), old))?;
    }
    tx.commit()?;
    let notes = engine
        .cas
        .put_immutable_blob(&org, b"%PDF-1.7\nnotes", "application/pdf", "annual-notes")
        .await?;
    let id = TaxId::generate();
    let body = json!({"selection":{"year":2026,"filingUnitId":unit},"snapshotId":id,"documentDate":"2027-03-15","notesSha256":notes.sha256_hex});
    let mut partial = ctx.clone();
    partial.read_sensitive = false;
    let denied = engine
        .command_bus
        .dispatch(
            &partial,
            CommandEnvelope {
                command_key: bfo::GENERATE.into(),
                idempotency_key: "annual-scope-test".into(),
                payload: body.clone(),
            },
        )
        .await
        .expect_err("partial statutory view");
    assert_eq!(denied.status, 403);
    let tx = engine.host.begin_immediate_write().await?;
    assert_eq!(
        tx.conn()?.query_row(
            "SELECT count(*) FROM tax_return_snapshot WHERE org_id=?1 AND id=?2",
            (org.as_str(), id.as_str()),
            |row| row.get::<_, i64>(0),
        )?,
        0
    );
    tx.commit()?;
    let send = async |key: &'static str, idem: &str, body: serde_json::Value| {
        dispatch_command(
            &init.core,
            envelope(&org, Call::new(key, idem, body)).expect("command"),
        )
        .await
    };
    assert_eq!(
        send(bfo::GENERATE, "annual-generation", body)
            .await?
            .aggregate_id,
        id.as_str()
    );
    let tx = engine.host.begin_immediate_write().await?;
    let (xml,input):(Vec<u8>,String)=tx.conn()?.query_row("SELECT f.payload,s.input_snapshot_jcs FROM tax_return_snapshot s JOIN tax_return_file f ON f.org_id=s.org_id AND f.snapshot_id=s.id WHERE s.org_id=?1 AND s.id=?2 AND s.status='READY_FOR_SIGN' AND s.cel_critical_refusal_count=0",(org.as_str(),id.as_str()),|r|Ok((r.get(0)?,r.get(1)?)))?;
    tx.commit()?;
    assert!(std::str::from_utf8(&xml).is_err());
    let xml = encoding_rs::WINDOWS_1251.decode(&xml).0;
    assert!(xml.contains("ДенежнСр СумОтч=\"7\""));
    assert!(xml.contains("УставКапитал СумОтч=\"7\""));
    let input: serde_json::Value = serde_json::from_str(&input)?;
    for sha in [
        input["xmlSha256"].as_str(),
        input["pdfSha256"].as_str(),
        Some(notes.sha256_hex.as_str()),
    ] {
        let blob = aifina_ports::CustodyBlobRef(format!("vault://sha256/{}", sha.ok_or("digest")?));
        assert_eq!(
            engine
                .cas
                .delete_blob(&org, &blob)
                .await
                .expect_err("legal hold")
                .status,
            423
        );
    }
    send(
        bfo::SEAL,
        "annual-seal-year",
        json!({"snapshotId":id,"ownersResolution":"Minutes 17"}),
    )
    .await?;
    let tx = engine.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(db.query_row("SELECT count(*) FROM fin_period_lock WHERE org_id=?1 AND book_code='RSBU' AND lock_status='BFO_APPROVED_SEALED'",[org.as_str()],|r|r.get::<_,i64>(0))?,12);
    tx.commit()?;
    let mut chief = ctx;
    chief.active_role_id = "chief_accountant".into();
    let reopened=engine.command_bus.dispatch(&chief,CommandEnvelope{command_key:"ledger.period.reopen".into(),idempotency_key:"sealed-year-reopen".into(),payload:json!({"bookCode":"RSBU","periodDate":"2026-12-01","expectedEpoch":4,"reason":"correction","approvalId":CommandReceiptId::generate()})}).await.expect_err("terminal year");
    assert_eq!(reopened.status, 409);
    assert_eq!(reopened.code, "aifina.ledger.sealed_bfo_immutable");
    Ok(())
}
