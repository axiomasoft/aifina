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
#[path = "../../aifina-api/tests/approval_restart/conformance.rs"]
mod conformance;
#[path = "../../aifina-api/tests/approval_restart/decision.rs"]
mod decision;

const EXPECT: [&str; 4] = [
    "MGMT:debit:26:43:USD",
    "MGMT:credit:62:43:USD",
    "RSBU:debit:26:43:USD",
    "RSBU:credit:62:43:USD",
];

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[tokio::test]
async fn scenario_runner_hitl_primary_commit_and_replay() -> Result<()> {
    let signing = SigningKey::from_bytes(&[71; 32]);
    if std::env::var_os("AIFINA_CONFIRMATION_SMOKE_CHILD").is_none() {
        for mode in ["signed", "delegated", "direct"] {
            let status = std::process::Command::new(std::env::current_exe()?)
                .args(["hitl_primary_commit_and_replay", "--nocapture"])
                .env("AIFINA_CONFIRMATION_SMOKE_CHILD", mode)
                .env("AIFINA_HITL_STATE_KEY_HEX", hex::encode([19; 32]))
                .env(
                    "AIFINA_HITL_SOURCE_VERIFY_KEY_HEX",
                    hex::encode(signing.verifying_key().as_bytes()),
                )
                .env("AIFINA_HITL_AGENT_ACTOR_ID", ActorId::generate().as_str())
                .status()?;
            assert!(status.success(), "{mode}");
        }
        return Ok(());
    }
    let (_dir, dir, seal, org, init) = initialize().await?;
    let engine = &init.core.engine;
    let mut ctx = engine.local_tenant_context(CommandReceiptId::generate())?;
    ctx.active_role_id = PersonaId::ChiefAccountant.as_str().into();
    let mut source: Source =
        serde_json::from_str(include_str!("../tests/fixtures/confirmation_source.json"))?;
    source.org_id = org.clone();
    source.grant_id = aifina_core::PrefixedUlid::generate("grt")?;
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
    let mode = std::env::var("AIFINA_CONFIRMATION_SMOKE_CHILD")?;
    if mode != "signed" {
        let mut agent = decision::person(&ctx);
        agent.actor_kind = ActorKind::Ai;
        agent.actor_id = ActorId::parse(&std::env::var("AIFINA_HITL_AGENT_ACTOR_ID")?)?;
        conn.execute(
            "INSERT INTO agt_session(org_id,id,actor_id,created_at_ms) VALUES(?1,?2,?3,1)",
            [org.as_str(), ctx.session_id.as_str(), ctx.actor_id.as_str()],
        )?;
        assert_eq!(
            conn.execute(
                "UPDATE agt_session SET is_tainted=1 WHERE org_id=?1 AND id=?2 AND is_tainted=0",
                [org.as_str(), ctx.session_id.as_str()]
            )?,
            1
        );
        tx.commit()?;
        decision::exercise(
            engine.command_bus.as_ref(),
            &agent,
            &source,
            mode == "delegated",
            Some(&ctx),
            None,
        )
        .await?;
        if mode == "direct" {
            conformance::exercise(
                engine.command_bus.as_ref(),
                &crate::adapters::NativeSemanticQuery(engine.host.clone()),
                &ctx,
                200,
            )
            .await?;
        }
        crate::api::shutdown_graceful(&init.core, 5000).await?;
        drop(init);
        let reopened = crate::api::open_local_core(
            dir,
            org.to_string(),
            "in_memory_test".into(),
            crate::api::KeystoreUnlockCredential::master_password(
                "StoreTesting#2026!".into(),
                false,
            ),
            seal,
        )
        .await?;
        let tx = reopened.engine.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        let lines = db
            .prepare(decision::LINES)?
            .query_map([org.as_str()], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        assert_eq!(lines, EXPECT);
        let counts:(i64,i64,i64,i64,i64)=db.query_row("SELECT
            (SELECT count(*) FROM agt_confirmation_tokens WHERE org_id=?1 AND status='committed' AND revision=1 AND length(token_digest)=32),
            (SELECT count(*) FROM agt_events WHERE org_id=?1 AND hitl_decision='approve' AND metadata->>'event'='ACTION_COMMITTED' AND metadata NOT LIKE '%mfa_%' AND result NOT LIKE '%proofToken%'),
            (SELECT used_minor FROM agt_autonomy_grants WHERE org_id=?1),
            (SELECT is_tainted FROM agt_session WHERE org_id=?1 AND id=?2),
            (SELECT count(*) FROM agt_events WHERE org_id=?1 AND metadata->>'vector' IS NOT NULL)",
            [org.as_str(),ctx.session_id.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
        assert_eq!(
            counts,
            (1, 1, 43, 1, if mode == "direct" { 213 } else { 0 })
        );
        tx.commit()?;
        crate::api::shutdown_graceful(&reopened, 5000).await?;
        return Ok(());
    }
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
    assert_eq!(original["resultType"], "input_required");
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
    let denial = call(edit.clone()).await?;
    assert_eq!(denial["status"], 403);
    assert_eq!(denial["code"], "aifina.auth.permission_denied");
    attest("step-up", &pending["result"]["challenge"])?;
    let commit = call(edit.clone()).await?;
    assert_eq!(commit["result"]["revision"], 2, "{commit}");
    let replay = call(edit).await?;
    assert_eq!(replay["result"]["revision"], 2);
    assert_eq!(replay["result"]["decision"], "edit_and_commit");
    let retry = decision::person(&ctx);
    decision::grant(&host.authz, &retry)?;
    host.authz.register_verified_mfa("retry-factor",serde_json::from_value(json!({
        "actorUserId":retry.actor_id,"sessionId":retry.session_id,"issuedAtEpochSeconds":now,
        "factorKind":"webauthn_passkey","verified":true,"boundOperation":challenge["result"]["challenge"]}))?);
    let req = canonicalize_jcs_string(&rpc(
        10,
        json!({"confirmation":{"requestState":other["requestState"],"action":"reject","proofToken":"retry-factor"}}),
    ))?;
    let terminal: Value = serde_json::from_str(&services.loopback(&retry, &req, now).await?)?;
    assert_eq!(terminal["status"], 410);
    assert_eq!(terminal["code"], "aifina.tx2.plan_terminal");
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
