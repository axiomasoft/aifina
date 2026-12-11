use super::procurement::PATH;
use crate::{
    ApiConfig, ApiState, build_router,
    wire::{WireSignatureInput, sibling_host},
};
use aifina_core::{canonicalize_jcs_bytes, canonicalize_jcs_string};
use aifina_store_sqlite::local_vault_cas_adapter::LocalVaultCasAdapter;
use aifina_testkit::license::test_signing_key;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;
const FIXTURE: &[u8] = include_bytes!("../../../aifina-bridges/fixtures/procurement_award.json");
const ORG: &str = "org_01J00000000000000000000001";
const TEN: &str = "ten_01J00000000000000000000001";
const CONTRACT: &str = "cnt_00000000000000000000000001";
const ACCOUNT: &str = "pay_00000000000000000000000001";
const FEE: &str = "art_00000000000000000000000001";
const PROFIT: &str = "art_00000000000000000000000002";
#[tokio::test]
async fn signed_procurement_award_replay() -> Result<(), Box<dyn std::error::Error>> {
    let mut state = ApiState::new(ApiConfig::default(), Default::default());
    let (dir, host) = sibling_host::configure(&mut state).await?;
    state.authz.with_lock(|a| {
        a.direction_scopes.insert(
            (ORG.into(), "usr_01J00000000000000000000001".into()),
            vec!["*".into()],
        );
        Ok(())
    })?;
    let body: Value = serde_json::from_slice(FIXTURE)?;
    assert_eq!(canonicalize_jcs_bytes(&body)?, FIXTURE);
    let uuid = body["contractUuid"].as_str().ok_or("uuid")?;
    let profile = json!({"mode":"SPECIAL_55_IGK_275FZ","role":"HEAD_CONTRACTOR","articles":{"BANK_FEES":{"articleId":FEE},"POST_EIS_PROFIT_SWEEP":{"articleId":PROFIT}}});
    let config = json!({"schema_dir":dir.path(),"bindings":{"producer":{"key":STANDARD.encode(test_signing_key().verifying_key().as_bytes()),"external_system":"PROCUREMENT","persona":"chief_accountant","actor_id":"usr_01J00000000000000000000001","tenant_id":TEN,"org_id":ORG}},
        "contracts":{"producer":{uuid:{"contract":CONTRACT,"article":FEE,"filingUnit":"tax_00000000000000000000000001","direction":"dir_00000000000000000000000006","profile":profile}}}});
    let now = 1800000000;
    state.set_clock_override_epoch_secs(Some(now));
    let cas = LocalVaultCasAdapter::new(dir.path().join("vault"), [7; 32].into())?;
    state.configure_procurement_sqlite(
        host.clone(),
        Arc::new(cas),
        &canonicalize_jcs_bytes(&config)?,
    )?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute_batch(include_str!(
        "../../../aifina-store-sqlite/src/adapters/catering/fixtures/accounting.sql"
    ))?;
    let release =
        aifina_pack_ru_pack_builder::release_candidate::prepare_release("2026.10.0", vec![])?;
    let (_, policy) = release.parse()?;
    db.execute("INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,activated_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs) VALUES('tax_00000000000000000000000002',?1,?2,'pack.ru.vat.2026','tax_00000000000000000000000001','2026.10.0',lower(hex(zeroblob(32))),'verified','ACTIVE',1,1,'pkg_00000000000000000000000001',?3,?4,X'00','{}')",(TEN,ORG,std::str::from_utf8(&release.manifest)?,canonicalize_jcs_string(&policy)?))?;
    db.execute_batch(&format!("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES('{ORG}','pty_00000000000000000000000001',1,'COMPANY','Buyer','buyer','{{}}',1,0,'/');
        INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active) VALUES('{ORG}','{CONTRACT}',1,'pty_00000000000000000000000001','1','2026-01-01','RUB',1);
        INSERT INTO ext_identity_link(org_id,id,created_at,external_system,entity_kind,external_id,internal_id) VALUES('{ORG}','ext_00000000000000000000000001',1,'PROCUREMENT','contract','{uuid}','{CONTRACT}');
        INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref) VALUES('{ORG}','{ACCOUNT}','bank','secret');
        INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES('{ORG}','{ACCOUNT}','{ACCOUNT}','40706810400000012345','044525999','RUB');"))?;
    tx.commit()?;
    let app = build_router(Arc::new(state));
    let post =
        async |raw: &[u8], signed: &[u8], n| -> Result<(u16, Value), Box<dyn std::error::Error>> {
            let nonce = format!("procurement-test-{n}");
            let target = format!("{PATH}?version=1");
            let signature = WireSignatureInput {
                method: "POST",
                target: &target,
                timestamp_secs: now,
                nonce: &nonce,
                jcs_body: signed,
            }
            .header_value("producer", &test_signing_key());
            let r = app
                .clone()
                .oneshot(
                    Request::post(target)
                        .header("content-type", "application/json")
                        .header("Idempotency-Key", nonce)
                        .header("X-Axioma-Wire-Signature", signature)
                        .body(Body::from(raw.to_vec()))?,
                )
                .await?;
            Ok((
                r.status().as_u16(),
                serde_json::from_slice(&to_bytes(r.into_body(), 65536).await?)?,
            ))
        };
    let mut changed = body;
    changed["advanceTargetMinor"] = json!("1");
    let changed = canonicalize_jcs_bytes(&changed)?;
    assert_eq!(post(&changed, FIXTURE, 1).await?.0, 401);
    let tx = host.begin_immediate_write().await?;
    assert_eq!(
        tx.conn()?
            .query_row("SELECT count(*) FROM procurement_event_log", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    tx.commit()?;
    let (status, r) = post(FIXTURE, FIXTURE, 2).await?;
    assert_eq!(status, 200, "{r}");
    let (status, replay) = post(FIXTURE, FIXTURE, 3).await?;
    assert_eq!(status, 200, "{replay}");
    assert!(r["cmdReceiptId"].is_string());
    assert_eq!(r["cmdReceiptId"], replay["cmdReceiptId"]);
    assert_eq!(r["data"], replay["data"]);
    assert_eq!(replay["idempotencyReplayed"], true);
    assert_eq!(post(&changed, &changed, 4).await?.0, 409);
    let tx = host.begin_immediate_write().await?;
    let facts:(String,String,i64,i64,i64)=tx.conn()?.query_row("SELECT account_id,allowlist_jcs,advance_target_minor,(SELECT count(*) FROM procurement_event_log),(SELECT count(*) FROM fin_journal_entry) FROM procurement_contract WHERE org_id=?1 AND igk_code='00000000000000000001'",[ORG],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
    assert_eq!(
        (facts.0.as_str(), facts.2, facts.3, facts.4),
        (ACCOUNT, 366000000, 1, 0)
    );
    let grants: Value = serde_json::from_str(&facts.1)?;
    assert_eq!(grants[0]["articleId"], FEE);
    assert_eq!(grants[1]["code"], "POST_EIS_PROFIT_SWEEP");
    Ok(())
}
