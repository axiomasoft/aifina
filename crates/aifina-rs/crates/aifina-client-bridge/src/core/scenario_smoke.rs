use super::journal_host::{envelope, initialize};
use crate::api::{dispatch_command, query_metadata};
use aifina_core::{
    ActorId, CommandReceiptId, CurrencyCode, JournalEntryId, Money, OrgId, PartyId, PrefixedUlid,
    canonicalize_jcs_bytes, canonicalize_jcs_string,
};
use aifina_ports::{QueryRequest, SemanticQuery, scenario::StandingAuthorization};
use aifina_store_sqlite::{
    adapters::scenario,
    rusqlite::{Connection, params},
};
use aifina_testkit::{
    document_scenario::Call,
    journal_fixture::{
        CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
    },
};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) fn memory(
    db: &Connection,
    org: &OrgId,
    category: &str,
) -> Result<(PrefixedUlid, PartyId)> {
    let bank = PrefixedUlid::generate("pay")?;
    let conn = PrefixedUlid::generate("pay")?;
    let party = PartyId::generate();
    db.execute("INSERT INTO bnk_connection(id,org_id,provider_code,proxyma_secret_ref) VALUES(?1,?2,'bank','vault-key')",[conn.as_str(),org.as_str()])?;
    db.execute("INSERT INTO bnk_account(id,org_id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,'12345678901234567890','123456789','USD')",[bank.as_str(),org.as_str(),conn.as_str()])?;
    db.execute("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES(?1,?2,1,'org','Client','client','{}',1,0,'/')",[org.as_str(),party.as_str()])?;
    db.execute("INSERT INTO org_categorization_memory(org_id,id,account_id,party_id,purpose_key,category,confirmed_count) VALUES(?1,?2,?3,?4,'Service',?5,5)",params![org.as_str(),PrefixedUlid::generate("mem")?.as_str(),bank.as_str(),party.as_str(),category])?;
    let deal = json!({"party_id":party,"as_of":"2026-03-15","amount":{"minor":"43","currency":"USD"},"prepayment":true});
    db.execute("INSERT INTO pty_due_diligence_check(org_id,id,party_id,request_key,request_digest,checked_on,fresh_through,disposition,score,deal_jcs,dossier_ref) VALUES(?1,?2,?3,'fixture','fixture','2026-03-15','2026-03-15','Green',100,?4,'fixture')",params![org.as_str(),PrefixedUlid::generate("chk")?.as_str(),party.as_str(),canonicalize_jcs_string(&deal)?])?;
    Ok((bank, party))
}
#[tokio::test]
async fn scenario_runner_post_digest_tombstone_and_resume() -> Result<()> {
    let signing = SigningKey::from_bytes(&[39; 32]);
    if std::env::var_os("AIFINA_SCENARIO_SMOKE_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe()?)
            .arg("scenario_runner_post_digest_tombstone_and_resume")
            .env("AIFINA_SCENARIO_SMOKE_CHILD", "1")
            .env(
                "AIFINA_BANK_SOURCE_VERIFY_KEY_HEX",
                hex::encode(signing.verifying_key().as_bytes()),
            )
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let (_dir, _db, _seal, org, init) = initialize().await?;
    let core = init.core;
    let ctx = core
        .engine
        .local_tenant_context(CommandReceiptId::generate())?;
    let tx = core.engine.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let foreign = OrgId::generate();
    for owner in [&org, &foreign] {
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','US','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",params![owner.as_str(),ctx.tenant_id.as_str()])?;
    }
    db.execute_batch(&cash_and_receivable_accounts(org.as_str(), "USD"))?;
    let (bank, party) = memory(db, &org, "62")?;
    let grant = StandingAuthorization {
        id: PrefixedUlid::generate("grt")?,
        org_id: org.clone(),
        grantor_id: ActorId::generate(),
        account_id: bank.clone(),
        max_amount: Money::new(500, CurrencyCode::USD)?,
        minimum_confirmations: 5,
        minimum_confidence_nano: 960_000_000,
        maximum_z_nano: 3_000_000_000,
        starts_at: 1,
        expires_at: 4_000_000_000,
    };
    db.execute("INSERT INTO agt_autonomy_grants(id,tenant_id,org_id,issuer_identity_id,cap_minor,currency,created_at) VALUES(?1,?2,?3,?4,500,'USD',1)",params![grant.id.as_str(),ctx.tenant_id.as_str(),org.as_str(),grant.grantor_id.as_str()])?;
    db.execute("INSERT INTO agt_bank_grant_terms(id,org_id,grantor_id,account_id,authorization_jcs,expires_at_ms,revoked) VALUES(?1,?2,?3,?4,?5,4000000000000,0)",params![grant.id.as_str(),org.as_str(),grant.grantor_id.as_str(),bank.as_str(),canonicalize_jcs_string(&grant)?])?;
    let import = PrefixedUlid::generate("pay")?;
    db.execute("INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES(?1,?2,?3,?4,'2026-03-15','2026-03-15')",params![org.as_str(),import.as_str(),bank.as_str(),"a".repeat(64)])?;
    let mut steps = Vec::new();
    for ordinal in 0..4 {
        let id = PrefixedUlid::generate("pay")?;
        let fp = format!("{ordinal:064x}");
        db.execute("INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose) VALUES(?1,?2,?3,?4,'2026-03-15',43,'USD',1,0,?5,0,?5,'POSTED_SETTLED','Client','','Service')",params![org.as_str(),id.as_str(),bank.as_str(),import.as_str(),fp])?;
        let journal = JournalEntryId::generate();
        let mut f = JournalFixture::new(
            org.as_str(),
            ctx.actor_id.as_str(),
            journal.as_str(),
            "2026-03-15",
            CASH_VERSION,
            RECEIVABLE_VERSION,
        );
        f.amount = 43;
        f.currency = "USD";
        let money = Money::new(43, CurrencyCode::USD)?;
        steps.push(json!({"txId":id,"fingerprint":fp,"partyId":party,"category":"62","green":ordinal!=2,"confidenceNano":980000000,"median":money,"mad":money,"posting":f.posting()?}));
    }
    tx.commit()?;
    let start = |run: &PrefixedUlid, steps: &[Value]| -> Result<Value> {
        let plan = json!({"runId":run,"orgId":org,"grantId":grant.id,"engagementEpoch":1,"policyEpoch":1,"staffEpoch":1,"expiresAt":grant.expires_at,"steps":steps});
        Ok(
            json!({"signature":hex::encode(signing.sign(&canonicalize_jcs_bytes(&plan)?).to_bytes()),"plan":plan}),
        )
    };
    let run = PrefixedUlid::generate("run")?;
    let send = async |key: &'static str, tag: &str, body: Value| -> Result<_> {
        Ok(dispatch_command(&core, envelope(&org, Call::new(key, tag, body))?).await?)
    };
    let mut tampered = start(&run, &steps[0..1])?;
    tampered["plan"]["steps"][0]["green"] = json!(false);
    assert!(
        send(scenario::START, "bad-signature", tampered)
            .await
            .is_err()
    );
    let tx = core.engine.host.begin_immediate_write().await?;
    tx.conn()?.execute_batch("CREATE TRIGGER reject_step_receipt BEFORE INSERT ON agt_idempotency_records BEGIN SELECT RAISE(ABORT,'receipt unavailable'); END;")?;
    tx.commit()?;
    assert!(
        send(
            scenario::START,
            "successful-bank-run",
            start(&run, &steps[0..1])?
        )
        .await
        .is_err()
    );
    let tx = core.engine.host.begin_immediate_write().await?;
    let effects:i64=tx.conn()?.query_row("SELECT (SELECT count(*) FROM agt_events)+(SELECT count(*) FROM agt_scenario_runs)+(SELECT count(*) FROM fin_journal_entry)+(SELECT used_minor FROM agt_autonomy_grants WHERE id=?1)",[grant.id.as_str()],|r|r.get(0))?;
    assert_eq!(effects, 0);
    tx.conn()?
        .execute_batch("DROP TRIGGER reject_step_receipt")?;
    tx.commit()?;
    send(
        scenario::START,
        "successful-bank-run",
        start(&run, &steps[0..1])?,
    )
    .await?;
    let filters = json!({"posted_on":"2026-03-15"});
    let digest: Value = serde_json::from_str(
        &query_metadata(
            &core,
            scenario::DIGEST.into(),
            canonicalize_jcs_string(&filters)?,
        )
        .await?,
    )?;
    assert_eq!(
        digest["postings"]
            .as_array()
            .ok_or("missing postings")?
            .len(),
        1
    );
    assert_eq!(
        digest["postings"][0]["amount"],
        json!({"minor":"43","currency":"USD"})
    );
    let mut other = ctx.clone();
    other.org_id = foreign;
    let page = crate::adapters::NativeSemanticQuery(core.engine.host.clone())
        .execute(
            &other,
            QueryRequest {
                view_key: scenario::DIGEST.into(),
                filters,
                cursor: None,
                limit: 10,
            },
        )
        .await?;
    assert_eq!(page.data["postings"], json!([]));
    let second = PrefixedUlid::generate("run")?;
    send(
        scenario::START,
        "second-bank-run",
        start(&second, &steps[1..])?,
    )
    .await?;
    let cursor = |i: usize| json!({"runId":second,"txId":steps[i]["txId"]});
    send(scenario::EXECUTE, "rejected-pivot", cursor(2)).await?;
    assert!(
        send(scenario::EXECUTE, "late-execution", cursor(2))
            .await
            .is_err()
    );
    for tag in ["resume-compensation", "repeat-compensation"] {
        send(scenario::RESUME, tag, cursor(1)).await?;
    }
    let tx = core.engine.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let keys=db.prepare("SELECT step_id,direction,idempotency_key,lease_status FROM agt_idempotency_records WHERE org_id=?1 AND scenario_run_id=?2 ORDER BY rowid")?.query_map([org.as_str(),second.as_str()],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?)))?.collect::<std::result::Result<Vec<_>,_>>()?;
    use aifina_ports::scenario::{Direction, receipt_key};
    assert_eq!(keys.len(), 3);
    for ((id, dir, key, status), (i, expected_dir, expected)) in keys.iter().zip([
        (1, "execute", "executed"),
        (2, "execute", "compensated_tombstone"),
        (1, "compensate", "reversed"),
    ]) {
        assert_eq!(id, steps[i]["txId"].as_str().ok_or("missing target")?);
        assert_eq!(dir, expected_dir);
        assert_eq!(status, expected);
        assert_eq!(
            *key,
            receipt_key(
                &org,
                &second,
                id,
                if dir == "execute" {
                    Direction::Execute
                } else {
                    Direction::Compensate
                }
            )?
        );
    }
    let measures:(i64,i64,i64)=db.query_row("SELECT COUNT(*),SUM(base_amount_minor),MIN(base_amount_minor) FROM fin_journal_line WHERE org_id=?1 AND side='debit'",[org.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(measures, (3, 43, -43));
    let receipts:i64=db.query_row("SELECT COUNT(*) FROM agt_idempotency_records s JOIN cmd_receipt c ON (c.org_id,c.id)=(s.org_id,s.receipt_id) WHERE s.org_id=?1 AND c.status='COMPLETED'",[org.as_str()],|r|r.get(0))?;
    assert_eq!(receipts, 4);
    tx.commit()?;
    Ok(())
}
