use super::super::journal_host::initialize;
use super::*;
use aifina_core::{canonicalize_jcs_bytes, canonicalize_jcs_string};
use aifina_ports::FileCustodyPort;
use aifina_store_sqlite::{
    adapters::hitl::{Source, TOOL},
    rusqlite::params,
};
use aifina_testkit::journal_fixture::cash_and_receivable_accounts;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[tokio::test]
async fn scenario_runner_hitl_primary_commit_and_replay() -> Result<()> {
    let signing = SigningKey::from_bytes(&[71; 32]);
    if std::env::var_os("AIFINA_CONFIRMATION_SMOKE_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe()?)
            .arg("hitl_primary_commit_and_replay")
            .env("AIFINA_CONFIRMATION_SMOKE_CHILD", "1")
            .env("AIFINA_HITL_STATE_KEY_HEX", hex::encode([19; 32]))
            .env(
                "AIFINA_HITL_SOURCE_VERIFY_KEY_HEX",
                hex::encode(signing.verifying_key().as_bytes()),
            )
            .env("AIFINA_HITL_AGENT_ACTOR_ID", ActorId::generate().as_str())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let (_dir, _db, _seal, org, init) = initialize().await?;
    let engine = &init.core.engine;
    let mut ctx = engine.local_tenant_context(CommandReceiptId::generate())?;
    ctx.active_role_id = PersonaId::ChiefAccountant.as_str().into();
    let mut source: Source =
        serde_json::from_str(include_str!("../tests/fixtures/confirmation_source.json"))?;
    source.org_id = org.clone();
    let doc = &source.postings["26"].document_id;
    let tx = engine.host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    conn.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','US','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",params![org.as_str(),ctx.tenant_id.as_str()])?;
    let accounts = cash_and_receivable_accounts(org.as_str(), "USD");
    conn.execute_batch(&accounts.replace("'51'", "'26'"))?;
    let other = accounts.replace("051'", "044'").replace("062'", "068'");
    conn.execute_batch(&other.replace("'51'", "'44.01'").replace("'62'", "'68'"))?;
    conn.execute("INSERT INTO agt_autonomy_grants(id,tenant_id,org_id,issuer_identity_id,cap_minor,currency,created_at) VALUES(?1,?2,?3,?4,100,'USD',1)",params![source.grant_id.as_str(),ctx.tenant_id.as_str(),org.as_str(),std::env::var("AIFINA_HITL_AGENT_ACTOR_ID")?])?;
    let commands: Vec<(String, Value)> =
        serde_json::from_str(include_str!("../tests/fixtures/confirmation_draft.json"))?;
    for (key, v) in commands {
        ctx.correlation_id = CommandReceiptId::generate();
        use aifina_store_sqlite::adapters::metadata::dispatch;
        let receipt = ctx.correlation_id.as_str();
        dispatch(conn, &ctx, &key, &v, receipt, 2000, false)?;
    }
    let (_, party) = super::super::scenario_smoke::memory(conn, &org, "26")?;
    conn.execute(
        "UPDATE doc_header SET party_id=?3 WHERE org_id=?1 AND id=?2",
        params![
            org.as_str(),
            doc.as_ref().ok_or("missing doc")?.as_str(),
            party.as_str()
        ],
    )?;
    tx.commit()?;
    let sig = hex::encode(signing.sign(&canonicalize_jcs_bytes(&source)?).to_bytes());
    let bytes = canonicalize_jcs_bytes(&json!({"source":source,"signature":sig}))?;
    let blob = engine
        .cas
        .put_immutable_blob(&org, &bytes, "application/json", "source")
        .await?;
    let args = json!({"doc_id":doc,"accounting_date":"2026-03-15","cost_account":"26","expected_gross_minor":"43","expected_vat_minor":"0","vat_rate_code":"VAT_0","expected_revision":1,"vaulter_blob_ref":blob.blob_ref});
    let rpc = |id, meta: Value| json!({"id":id,"jsonrpc":"2.0","method":"tools/call","params":{"name":TOOL,"arguments":args,"_meta":meta}});
    let prepare = async |id| -> Result<Value> {
        let req = canonicalize_jcs_string(&rpc(id, json!({})))?;
        let raw = engine.mcp_loopback(&req).await?;
        Ok(serde_json::from_str::<Value>(&raw)?["result"].clone())
    };
    let original = prepare(7).await?;
    assert_eq!(original["resultType"], "input_required", "{original}");
    let other = prepare(8).await?;
    let host = engine.mcp_host.get().ok_or("missing host")?;
    let host = host.as_ref().map_err(Clone::clone)?;
    let services = host.services(engine);
    let call = async |m: Value| -> Result<Value> {
        let mut ctx = ctx.clone();
        ctx.correlation_id = CommandReceiptId::generate();
        let req = canonicalize_jcs_string(&rpc(9, json!({"confirmation":m})))?;
        let raw = services
            .loopback(&ctx, &req, jiff::Timestamp::now().as_second())
            .await?;
        Ok(serde_json::from_str(&raw)?)
    };
    let mut edit = json!({"requestState":original["requestState"],"action":"edit_and_commit","costAccount":"44.01"});
    let pending = call(edit.clone()).await?;
    let now = jiff::Timestamp::now().as_second();
    let attest = |token, challenge: &Value| -> Result<()> {
        let evidence = json!({"actorUserId":ctx.actor_id, "sessionId":ctx.session_id,
            "issuedAtEpochSeconds":now, "factorKind":"webauthn_passkey", "verified":true, "boundOperation":challenge});
        host.authz
            .register_verified_mfa(token, serde_json::from_value(evidence)?);
        Ok(())
    };
    let mut reject = json!({"requestState":other["requestState"],"action":"reject"});
    let challenge = call(reject.clone()).await?;
    attest("reject", &challenge["result"]["challenge"])?;
    reject["proofToken"] = json!("reject");
    assert_eq!(call(reject).await?["result"]["decision"], "reject");
    edit["proofToken"] = json!("step-up");
    attest("step-up", &original["challenge"])?;
    assert_eq!(call(edit.clone()).await?["status"], 403);
    attest("step-up", &pending["result"]["challenge"])?;
    let commit = call(edit.clone()).await?;
    assert_eq!(commit["result"]["revision"], 2, "{commit}");
    assert_eq!(call(edit).await?, commit);
    let tx = engine.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let streak:i64=db.query_row("SELECT confirmed_count FROM org_categorization_memory WHERE org_id=?1 AND party_id=?2 AND category='26'",[org.as_str(),party.as_str()],|r|r.get(0))?;
    assert_eq!(streak, 0);
    let checks = include_str!("../tests/fixtures/confirmation_outcome.sql");
    let actual: String = db.query_row(checks, [org.as_str()], |r| r.get(0))?;
    assert_eq!(
        serde_json::from_str::<Value>(&actual)?,
        json!({"rejected":1,"editedDebits":2,"superseded":1,"committed":1,"events":2,"lines":4,"usedMinor":"43","receipts":1,"outbox":true})
    );
    tx.commit()?;
    Ok(())
}
