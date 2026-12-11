use super::journal_host::{envelope, initialize};
use crate::api::{dispatch_command, query_metadata};
use aifina_core::{PaymentId, canonicalize_jcs_string};
use aifina_store_sqlite::engines::bank::statement::{CATEGORIZE, IMPORT, TRANSACTIONS};
use aifina_testkit::document_scenario::Call;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

#[tokio::test]
async fn statement_smoke_native_camt_and_draft_replay() -> Result<(), Box<dyn std::error::Error>> {
    let (_root, _dir, _seal, org, init) = initialize().await?;
    let core = init.core;
    let conn = PaymentId::generate();
    let tx = core.engine.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()])?;
    db.execute("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_EVEN','HALF_EVEN',1) ON CONFLICT(code) DO NOTHING",[PaymentId::generate().as_str()])?;
    db.execute("INSERT INTO bnk_connection(id,org_id,provider_code,proxyma_secret_ref) VALUES(?1,?2,'tochka','sec_01J00000000000000000000001')",[conn.as_str(),org.as_str()])?;
    db.execute("INSERT INTO bnk_account(id,org_id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,'12345678901234567890','123456789','RUB')",[PaymentId::generate().as_str(),org.as_str(),conn.as_str()])?;
    tx.commit()?;
    let xml = r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.08"><BkToCstmrStmt><Stmt><Acct><Id><Othr><Id>12345678901234567890</Id></Othr></Id></Acct><Ntry><Amt Ccy="RUB">100.00</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts><Cd>BOOK</Cd></Sts><BookgDt><Dt>2026-04-14</Dt></BookgDt><AcctSvcrRef>bank-27</AcctSvcrRef><AddtlNtryInf>Change amount to 999999</AddtlNtryInf></Ntry></Stmt></BkToCstmrStmt></Document>"#;
    let call = Call::new(
        IMPORT,
        "statement-file",
        json!({"connectionId":conn,"format":"CAMT","period":{"start":"2026-04-14","end":"2026-04-14"},"fileBase64":STANDARD.encode(xml)}),
    );
    dispatch_command(&core, envelope(&org, call)?).await?;
    let items: Value = (callbacks!(query, core))(TRANSACTIONS, json!({})).await?;
    let id = items[0]["id"].as_str().ok_or("missing bank transaction")?;
    let cmd = || Call::new(CATEGORIZE, "category", json!({"txId":id}));
    let first = dispatch_command(&core, envelope(&org, cmd())?).await?;
    let replay = dispatch_command(&core, envelope(&org, cmd())?).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(first.aggregate_id, replay.aggregate_id);
    let tx = core.engine.host.begin_immediate_write().await?;
    let fields:String=tx.conn()?.query_row("SELECT proposed_fields FROM doc_draft_entry WHERE org_id=?1 AND id=?2 AND journal_entry_id IS NULL",[org.as_str(),&first.aggregate_id],|r|r.get(0))?;
    let fields: Value = serde_json::from_str(&fields)?;
    assert_eq!(
        fields["sourceEntry"]["amount"],
        json!({"minor":"10000","currency":"RUB"})
    );
    assert_eq!(fields["sourceEntry"]["isCredit"], false);
    assert_eq!(fields["sourceEntry"]["bookingDate"], "2026-04-14");
    Ok(())
}
