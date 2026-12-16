use crate::{
    ApiConfig, ApiState, build_router,
    wire::{WireSignatureInput, sibling_host},
};
use aifina_core::{ActorKind, OrgId, canonicalize_jcs_bytes};
use aifina_store_sqlite::adapters::catering::fixtures::*;
use aifina_store_sqlite::{
    adapters::{coa, journal, settlement},
    licensing::{self, SqliteEntitlementStore, SqliteLicensingConfig},
    local_vault_cas_adapter::LocalVaultCasAdapter,
    standalone_db_opener::SqliteLifecycleHost,
};
use aifina_testkit::license::{signed_license, test_signing_key};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use ed25519_dalek::{Signature, Signer};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;
const NOW: i64 = 1800000000;
struct Fixture {
    _dir: tempfile::TempDir,
    host: Arc<SqliteLifecycleHost>,
    cas: Arc<LocalVaultCasAdapter>,
    app: Router,
}
impl Fixture {
    async fn new(wage: &str, licensed: bool) -> Result<Self, Error> {
        let mut s = ApiState::new(ApiConfig::default(), Default::default());
        let (dir, host) = sibling_host::configure(&mut s).await?;
        let cas = Arc::new(LocalVaultCasAdapter::new(
            dir.path().join("cas"),
            [8; 32].into(),
        )?);
        let sk = test_signing_key();
        let vk = sk.verifying_key();
        let mut ring = aifina_licensing::TrustedKeyRing::empty();
        ring.insert("axioma-lic-ed25519-2026-q4", vk);
        let license = SqliteEntitlementStore::try_new(SqliteLicensingConfig {
            verifying_keys: ring,
            custom_schema_json: None,
            local_instance_id: None,
            local_hw_traits: None,
        })?;
        let config = json!({"bindings":{"pos":{"key":STANDARD.encode(vk.as_bytes()),"persona":"chief_accountant","actor_id":"usr_01J00000000000000000000001","tenant_id":"ten_01J00000000000000000000001","org_id":ORG}},"outbound_kid":"issuer","outbound_seed_hex":hex::encode([9;32])});
        s.configure_catering_sqlite(
            host.clone(),
            license.clone(),
            cas.clone(),
            &canonicalize_jcs_bytes(&config)?,
        )?;
        s.set_clock_override_epoch_secs(Some(NOW));
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        coa::apply_coa_dimensions_migration(db)?;
        journal::apply_journal_migration(db)?;
        settlement::apply_settlement_migration(db)?;
        licensing::apply_sqlite_licensing_migrations(db)?;
        let base =
            aifina_pack_ru_pack_builder::release_candidate::prepare_release("2026.10.0", vec![])?;
        let (manifest, _) = base.parse()?;
        let overlay = aifina_pack_ru_pack_builder::release_candidate::prepare_catering_region(
            &manifest,
            "RU-30",
            2025,
            aifina_core::Money::new(6000000, aifina_core::CurrencyCode::RUB)?,
            "published",
        )?;
        seed_with_archives(db, &base, &overlay, wage)?;
        if licensed {
            let mut env: Value = serde_json::from_str(&signed_license(&sk)?)?;
            let payload = &mut env["envelope"]["payload"];
            payload["planeCTariffler"]["activeSlots"] = json!(["app:accounting", "conf:resto"]);
            env["envelope"]["signatureEd25519"] =
                json!(STANDARD.encode(sk.sign(&canonicalize_jcs_bytes(payload)?).to_bytes()));
            let (mut ctx, _) = s.sibling.catering.bindings.context(
                &s,
                "pos",
                aifina_core::CommandReceiptId::generate(),
                NOW,
            )?;
            ctx.actor_kind = ActorKind::Human;
            license
                .activate_axlic_on_conn(db, &ctx, &env["envelope"].to_string(), NOW)
                .map_err(|e| format!("{e:?}"))?;
        }
        tx.commit()?;
        Ok(Self {
            _dir: dir,
            host,
            cas,
            app: build_router(Arc::new(s)),
        })
    }
    async fn request(
        &self,
        route: &str,
        v: &Value,
        signed: &Value,
        n: u8,
        kid: &str,
    ) -> Result<(u16, Value), Error> {
        let path = format!("/api/v1/seams/catering/{route}");
        let method = if v.is_null() { "GET" } else { "POST" };
        let signature = WireSignatureInput {
            method,
            target: &path,
            timestamp_secs: NOW,
            nonce: &format!("catering-test-nonce-{n}"),
            jcs_body: &canonicalize_jcs_bytes(signed)?,
        }
        .header_value(kid, &test_signing_key());
        let r = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("X-Axioma-Wire-Signature", signature)
                    .header("Idempotency-Key", format!("catering-http-key-{n}"))
                    .header("Content-Type", "application/json")
                    .body(if v.is_null() {
                        Body::empty()
                    } else {
                        Body::from(canonicalize_jcs_bytes(v)?)
                    })?,
            )
            .await?;
        Ok((
            r.status().as_u16(),
            serde_json::from_slice(&to_bytes(r.into_body(), 65536).await?)?,
        ))
    }
    async fn source(&self, v: Value) -> Result<Value, Error> {
        custody(&*self.cas, &OrgId::parse(ORG)?, v).await
    }
}
#[tokio::test]
async fn signed_shift_replay() -> Result<(), Error> {
    let f = Fixture::new("6000000", true).await?;
    let a = f.source(shift()).await?;
    let mut changed = shift();
    changed["zReportNumber"] = json!(11);
    let b = f.source(changed).await?;
    assert_eq!(f.request("shifts", &b, &a, 1, "pos").await?.0, 401);
    let (status, r) = f.request("shifts", &a, &a, 2, "pos").await?;
    assert_eq!(status, 200, "{r}");
    assert_eq!(
        f.request("shifts", &a, &a, 3, "pos").await?.1["data"],
        r["data"]
    );
    assert_eq!(f.request("shifts", &b, &b, 4, "pos").await?.0, 409);
    assert_eq!(f.request("shifts", &a, &a, 5, "foreign").await?.0, 401);
    let tx = f.host.begin_immediate_write().await?;
    let counts:(i64,i64,i64,i64)=tx.conn()?.query_row("SELECT (SELECT count(*) FROM resto_shift_report),(SELECT count(*) FROM fin_posting_group),sum(CASE WHEN v.code='57.03' THEN l.amount_minor END),sum(CASE WHEN v.code='50.02' THEN l.amount_minor END) FROM fin_journal_line l JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id WHERE l.book_code='RSBU' AND l.side='debit'",[],|r|r.try_into())?;
    assert_eq!(counts, (1, 1, 300000, 150000));
    Ok(())
}
#[tokio::test]
async fn catering_delta_respects_entitlement() -> Result<(), Error> {
    let f = Fixture::new("6000000", false).await?;
    let a = shift();
    let (status, p) = f.request("shifts", &a, &a, 1, "pos").await?;
    assert_eq!(
        (status, p["code"].as_str()),
        (402, Some("aifina.lic.slot_resto_required"))
    );
    let tx = f.host.begin_immediate_write().await?;
    assert_eq!(
        tx.conn()?
            .query_row("SELECT count(*) FROM cmd_receipt", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    for wage in ["5999999", "6000000"] {
        let f = Fixture::new(wage, true).await?;
        let mut v = shift();
        let a = f.source(v.clone()).await?;
        let (status, r) = f.request("shifts", &a, &a, 1, "pos").await?;
        assert_eq!(status, 200, "{r}");
        let tx = f.host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(include_str!(
            "../../../aifina-store-sqlite/src/adapters/catering/fixtures/crossing.sql"
        ))?;
        tx.commit()?;
        v["shiftUlid"] = json!(aifina_core::ExtensionId::generate());
        let b = f.source(v).await?;
        let (status, r) = f.request("shifts", &b, &b, 2, "pos").await?;
        assert_eq!(status, 200, "{r}");
        let (status, r) = f
            .request("tax-delta?year=2026", &Value::Null, &Value::Null, 3, "pos")
            .await?;
        assert_eq!(status, 200, "{r}");
        if wage == "6000000" {
            assert_eq!(r["decision"], "ELIGIBLE");
            assert!(r["command"].is_null());
            continue;
        }
        assert_eq!(
            r["command"],
            json!({"orgId":ORG,"tag1199":7,"effectiveDate":"2026-07-01","forceCloseShiftOn":"2026-06-30","forceCloseShiftAtLocalTime":"23:59:55"})
        );
        let sig = Signature::from_slice(
            &URL_SAFE_NO_PAD.decode(r["signature"]["ed25519"].as_str().ok_or("signature")?)?,
        )?;
        ed25519_dalek::SigningKey::from_bytes(&[9; 32])
            .verifying_key()
            .verify_strict(&canonicalize_jcs_bytes(&r["command"])?, &sig)?;
    }
    Ok(())
}

#[tokio::test]
async fn inventory_zero_qty_and_doc_status_lookup() -> Result<(), Error> {
    let unlicensed = Fixture::new("6000000", false).await?;
    let (status, missing) = unlicensed
        .request("status/doc-zero-qty", &Value::Null, &Value::Null, 1, "pos")
        .await?;
    assert_eq!(
        (status, missing["code"].as_str()),
        (402, Some("aifina.lic.slot_resto_required"))
    );

    let f = Fixture::new("6000000", true).await?;
    let s = f.source(shift()).await?;
    let (status, shift_resp) = f.request("shifts", &s, &s, 2, "pos").await?;
    assert_eq!(status, 200, "{shift_resp}");
    let part_id = shift_resp["data"]["parts"][0]["reportId"]
        .as_str()
        .ok_or("missing reportId")?;

    let inv = json!({
        "schema": "resto.inventory_sheet.finalized.v1",
        "economicDate": "2026-06-14",
        "shiftPartId": part_id,
        "externalDocRef": "doc-zero-qty",
        "warehouseId": "cst_00000000000000000000000001",
        "fairValue": {"minor": "0", "currency": "RUB"},
        "period": "2026-04",
        "custodian": "chef",
        "comparisonGroup": "dairy",
        "lines": [{"itemId": "cst_00000000000000000000000002", "qtyMicro": "0"}]
    });
    let signed_inv = f.source(inv).await?;
    let (status, posted_inv) = f
        .request("inventory-sheets", &signed_inv, &signed_inv, 3, "pos")
        .await?;
    assert_eq!(status, 202, "{posted_inv}");
    assert_eq!(posted_inv["data"]["status"], "PENDING_VALUATION");

    let (status, doc_status) = f
        .request(
            "status/doc-zero-qty?eventKind=resto.inventory_sheet.finalized.v1",
            &Value::Null,
            &Value::Null,
            4,
            "pos",
        )
        .await?;
    assert_eq!(status, 200, "{doc_status}");
    assert_eq!(doc_status["externalDocRef"], "doc-zero-qty");
    assert_eq!(doc_status["status"], "PENDING_VALUATION");
    assert!(doc_status["journalId"].is_null());

    let val = json!({
        "schema": "resto.stock_valuation.v1",
        "externalDocRef": "doc-zero-qty",
        "eventKind": "resto.inventory_sheet.finalized.v1",
        "valuationRef": "smoke-inv-val-1",
        "shortage": {"minor": "25000", "currency": "RUB"},
        "normBasis": {"minor": "25000", "currency": "RUB"},
        "norm": "documented_allowance",
        "employeeLiable": false,
        "shortageGroup": ["2026-04", "chef", "dairy"],
        "fairValue": {"minor": "0", "currency": "RUB"},
        "period": "2026-04",
        "custodian": "chef",
        "comparisonGroup": "dairy"
    });
    let (status, unlicensed_val) = unlicensed
        .request("valuations", &val, &val, 6, "pos")
        .await?;
    assert_eq!(
        (status, unlicensed_val["code"].as_str()),
        (402, Some("aifina.lic.slot_resto_required"))
    );
    let (status, val_ok) = f.request("valuations", &val, &val, 7, "pos").await?;
    assert_eq!(status, 200, "{val_ok}");
    assert_eq!(val_ok["data"]["status"], "POSTED");
    let jid = val_ok["data"]["journalId"].as_str().ok_or("journalId")?;
    let (status, val_replay) = f.request("valuations", &val, &val, 8, "pos").await?;
    assert_eq!(status, 200, "{val_replay}");
    assert_eq!(val_replay["data"]["journalId"], jid);
    let mut val_conflict = val;
    val_conflict["shortage"] = json!({"minor": "25001", "currency": "RUB"});
    let (status, conflict) = f
        .request("valuations", &val_conflict, &val_conflict, 9, "pos")
        .await?;
    assert_eq!(
        (status, conflict["code"].as_str()),
        (409, Some("aifina.idempotency.fingerprint_mismatch"))
    );

    let (status, not_found) = f
        .request(
            "status/missing-doc-ref",
            &Value::Null,
            &Value::Null,
            5,
            "pos",
        )
        .await?;
    assert_eq!(
        (status, not_found["code"].as_str()),
        (404, Some("aifina.resource.not_found"))
    );
    Ok(())
}
