//! Native hardware approval crosses the FRB command boundary without secret input.
#![forbid(unsafe_code)]
use aifina_client_bridge::{UKEP_CONNECTOR, api::*};
use aifina_crypto_gost::pkcs11_bridge::ZeroizingPin;
use aifina_ports::{QueryRequest, SemanticQuery};
use aifina_store_sqlite::engines::ukep::{CHALLENGE, PREPARE, Runtime, SUBMIT};
use aifina_testkit::{
    document_scenario::Call,
    signature_claims_scenario::{ENV, Res as TestResult, Services, VAULT, provision, seed},
};
use ed25519_dalek::SigningKey;
use serde_json::json;
use std::sync::Arc;
use zeroize::{Zeroize, ZeroizeOnDrop};
#[expect(dead_code, reason = "Only the general hardware enrollment is shared")]
#[path = "support/filing_factor.rs"]
mod filing_factor;
#[expect(unused_macros, reason = "Full FRB receipts and errors required")]
#[path = "support/journal_host.rs"]
mod journal_host;

#[test]
fn pin_buffer_erases_and_drops() {
    fn requires_drop<T: ZeroizeOnDrop>() {}
    requires_drop::<ZeroizingPin>();
    let mut buffer = ZeroizingPin::new("synthetic".into());
    buffer.zeroize();
    assert!(buffer.as_str().is_empty());
}

#[cfg(feature = "desktop-pkcs11")]
#[test]
fn authenticated_provider_sessions() -> TestResult {
    use aifina_crypto_gost::pkcs11_bridge::{Pkcs11BridgeError, Pkcs11TokenBridge};
    // A disposable, pre-initialized SoftHSM test fixture only. No PIN in
    // process arguments, environment, serialized commands or error output.
    let module = std::env::var("AIFINA_TEST_SOFTHSM_MODULE")?;
    let _config = std::env::var("SOFTHSM2_CONF")?;
    let bridge = Pkcs11TokenBridge::load(std::path::Path::new(&module))?;
    let slots = bridge.list_token_slots()?;
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].manufacturer_id, "SoftHSM project");
    assert_eq!(slots[0].token_label, "disposable");
    let error = bridge
        .with_authenticated_session(
            slots[0].slot_id,
            ZeroizingPin::new("invalid-test-input".into()),
            |_| Ok(()),
        )
        .expect_err("invalid test factor");
    assert_eq!(error.ffi_status_code(), 43);
    assert!(!error.to_string().contains("invalid-test-input"));
    for outcome in ["success", "cancelled", "removed", "success"] {
        let result = bridge.with_authenticated_session(
            slots[0].slot_id,
            ZeroizingPin::new("12345678".into()),
            |_| {
                if outcome == "success" {
                    Ok(())
                } else {
                    Err(Pkcs11BridgeError::TokenOperationFailed(outcome.into()))
                }
            },
        );
        match result {
            Ok(()) => assert_eq!(outcome, "success"),
            Err(Pkcs11BridgeError::TokenOperationFailed(reason)) => assert_eq!(reason, outcome),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[tokio::test]
async fn native_signing_requires_current_hardware_approval() -> TestResult {
    if filing_factor::isolated("native_signing_requires_current_hardware_approval")? {
        return Ok(());
    }
    let (root, _, _, org, init) = journal_host::initialize().await?;
    let core = &init.core;
    let (db, _, query, ctx) = core.settlement_ports();
    let ctx = ctx?;
    let refs = provision(&ctx, core.statement_custody(), root.path()).await?;
    let tx = db.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",(org.as_str(),ctx.tenant_id.as_str()))?;
    tx.conn()?.execute_batch(&seed(&ctx, false, &refs))?;
    tx.commit()?;
    let services = Arc::new(Services::default());
    let settings = json!({"signers":[{"actorId":ctx.actor_id,"orgId":org,"principalInn":"7700000001","certThumbprint":"ab".repeat(32),"vaultId":VAULT,"requiresMandate":false}],
        "mandateDir":root.path(),"libcadesPath":"","skziProduct":"fixture","skziVersion":"1","tsaUrl":"","cprrUrl":"https://registry.test/check","cprrPin":"12".repeat(32)});
    let runtime = Arc::new(
        Runtime::new(
            serde_json::from_value(settings)?,
            SigningKey::from_bytes(&[17; 32]),
            services.clone(),
            services.clone(),
        )?
        .with_provider(services),
    );
    let send = async |cmd| {
        UKEP_CONNECTOR
            .scope(Arc::clone(&runtime), dispatch_command(core, cmd))
            .await
    };
    let deny = async |cmd| {
        let e = send(cmd).await.expect_err("hardware approval required");
        assert_eq!(e.status, 403);
        assert_eq!(e.code, "aifina.auth.ai_execution_forbidden");
        assert!(!e.detail.contains("synthetic"));
    };
    let now = || jiff::Timestamp::now().as_second();
    let target = json!({"envelopeId":ENV,"approvalIssuedAt":now()});
    let prepare = Call::new(PREPARE, "prepare", target);
    deny(journal_host::envelope(&org, prepare.clone())?).await;
    let approve = |call| filing_factor::approved_call(&org, call, SUBMIT);
    assert_eq!(send(approve(prepare)?).await?.aggregate_id, ENV);
    let page = query
        .execute(
            &ctx,
            QueryRequest {
                view_key: CHALLENGE.into(),
                filters: json!({"envelopeId":ENV}),
                limit: 1,
                cursor: None,
            },
        )
        .await?;
    assert_eq!(page.data["challenge"]["ttlSeconds"], 60);
    let body = json!({"envelopeId":ENV,"challenge":page.data["challenge"],"approvalIssuedAt":now(),"offline":true,
        "signature":{"cmsBytes":[98,101,115],"certThumbprintStribog":"ab".repeat(32),"signedAtEpochSeconds":now()}});
    let submit = |tag, b| approve(Call::new(SUBMIT, tag, b));
    let mut changed = submit("changed", body.clone())?;
    changed.payload_jcs = changed.payload_jcs.replace("[98,101,115]", "[98,101,116]");
    deny(changed).await;
    let mut extra = body.clone();
    extra["signature"]["pin"] = json!("synthetic");
    deny(submit("extra", extra)?).await;
    let mut stale = body.clone();
    stale["approvalIssuedAt"] = json!(now() - 120);
    deny(submit("stale", stale)?).await;
    let detached = submit("removed", body.clone())?;
    std::fs::remove_file(std::env::var("TKS_TEST_ENROLLMENT")?)?;
    deny(detached.clone()).await;
    let fresh = submit("fresh", body)?;
    deny(detached).await;
    assert_eq!(send(fresh).await?.aggregate_id, ENV);
    let tx = db.begin_immediate_write().await?;
    let row:(i64,String,String)=tx.conn()?.query_row("SELECT count(*),cades_level,hex(cms_der) FROM doc_ukep_signature WHERE org_id=?1 AND envelope_id=?2 GROUP BY cades_level,cms_der",(org.as_str(),ENV),|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(row, (1, "CADES_BES".into(), "626573".into()));
    tx.commit()?;
    Ok(())
}
