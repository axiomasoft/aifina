//! Production pack installation and execution from the persisted companion.
use ed25519_dalek::SigningKey;
use aifina_core::*;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use aifina_store_sqlite::{
    adapters::{journal, tax},
    engines::marketplaces::*,
    licensing,
};
use aifina_tax::adapters::dispatch::{InstallRequest, PackHost};
use aifina_tax_host::CountryPackHost;
use aifina_testkit::{license, vat_scenario::fixtures};

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const NOW: i64 = 1_775_779_200_000;

#[test]
fn installed_seller_component() -> Test {
    let db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA foreign_keys=ON; BEGIN IMMEDIATE;")?;
    db.execute_batch(include_str!(
        "../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    journal::apply_journal_migration(&db)?;
    let ctx = TenantCtx {
        tenant_id: TenantId::generate(),
        org_id: OrgId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "standalone_owner".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        policy_epoch: 1,
        staff_epoch: 1,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let org = ctx.org_id.as_str();
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",params![org,ctx.tenant_id.as_str()])?;
    // TUF observes host UTC itself. Anchor the two-day timestamp at the start of its UTC day.
    let day = jiff::Timestamp::now().as_second().div_euclid(86400) * 86400;
    let mut release = fixtures::build_ru_vat_release(day)?;
    db.execute_batch(&fixtures::seed_ru_vat_sql(&ctx.org_id, &release, false)?)?;
    aifina_licensing::apply_sqlite_licensing_migrations(&db)?;
    let key = license::test_signing_key();
    let mut keys = aifina_licensing::TrustedKeyRing::empty();
    keys.insert("axioma-lic-ed25519-2026-q4", key.verifying_key());
    let store = aifina_licensing::SqliteEntitlementStore::try_new(aifina_licensing::SqliteLicensingConfig {
        verifying_keys: keys,
        custom_schema_json: None,
        local_instance_id: None,
        local_hw_traits: None,
    })?;
    let signed: Value = serde_json::from_str(&license::signed_license(&key)?)?;
    store
        .activate_axlic_on_conn(
            &db,
            &ctx,
            &canonicalize_jcs_string(&signed["envelope"])?,
            NOW / 1000,
        )
        .map_err(|e| format!("{e:?}"))?;
    let install =
        |body: &Value| aifina_tax::command(&db, &ctx, "tax.install_pack", body, "seller-release", NOW);
    let module = release.request["module"].take();
    for bad in [Value::Null, json!("AGFzbQEAAAA=")] {
        release.request["module"] = bad;
        let err = install(&release.request)
            .err()
            .ok_or("accepted invalid companion")?;
        assert_eq!(
            (err.code.as_str(), err.status),
            ("aifina.tax.invalid_context", 422),
            "{err:?}"
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM tax_pack_install WHERE org_id=?1",
                [org],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
    }
    release.request["module"] = module;
    let receipt: Value = serde_json::from_str(&install(&release.request)?)?;
    assert_eq!(receipt["outcome"], "Activated");
    db.execute_batch("COMMIT")?;
    let (bytes,wasm,sha):(Vec<u8>,Vec<u8>,String)=db.query_row("SELECT pack_bytes,module_bytes,content_sha256 FROM tax_pack_install WHERE org_id=?1 AND tenant_id=?2 AND status='ACTIVE'",params![org,ctx.tenant_id.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(sha, release.digest);
    assert_eq!(hex::encode(Sha256::digest(&bytes)), sha);
    let req: InstallRequest = serde_json::from_value(release.request)?;
    let mut archive = CountryPackHost.archive(&req)?;
    assert_eq!(archive.bytes, bytes);
    let digest = archive
        .parse()?
        .0
        .wasm_module_sha256
        .ok_or("missing digest")?;
    assert_eq!(hex::encode(Sha256::digest(&wasm)), digest);
    let publisher = hex::encode(SigningKey::from_bytes(&[25; 32]).verifying_key().as_bytes());
    let pack = InstalledSellerTaxPack::from_signed_archive(&archive, &publisher)?;
    assert_eq!(
        pack.pack_sha256(),
        hex::encode(Sha256::digest(&archive.manifest))
    );
    archive.signature.clear();
    let err = InstalledSellerTaxPack::from_signed_archive(&archive, &publisher)
        .err()
        .ok_or("unsigned accepted")?;
    assert_eq!(err.code, "aifina.validation.invalid_payload");
    let mut runner = CountryPackHost.component(&wasm, &digest, org, NOW)?;
    let m = |n| WireMoney::new(n, CurrencyCode::RUB);
    let request = SellerTaxRequest {
        currency: CurrencyCode::RUB,
        input_vat_deductible: true,
        marketplace_inn: "7721546864".into(),
        wb_netting_period: None,
        ozon_premium_policy: None,
        lines: vec![],
        wb_reward: Some(serde_json::from_value(
            json!({"periodKey":"2026-04","nettingPeriod":"REPORT_WEEKLY","isClosingUpd":true,"rewardItems":[m(-6100000)],"rateWeights":{"22/122":m(1)},"provisional":[]}),
        )?),
    };
    let snap = pack.build_snapshot(&request)?;
    let native = aifina_pack_ru_wasm::dispatch_procedure(SELLER_TAX_PROCEDURE, &snap)
        .map_err(|e| e.detail)?;
    let guest = pack.run_with_runner(&mut runner, &request)?;
    assert_eq!((native.len(), guest.len()), (1, 1));
    let d = &guest[0];
    assert_eq!(
        (
            d.entry_kind.as_str(),
            d.sign,
            d.base_minor,
            d.tax_minor,
            d.gl_account_code.as_deref()
        ),
        ("TAX_OUTPUT", 1, 6100000, 1100000, Some("68.02"))
    );
    assert_eq!(d.tags, [("KVO:26".into(), 1)]);
    assert_eq!(native[0].metadata_json, d.metadata_json);
    let meta: Value = serde_json::from_str(&d.metadata_json)?;
    assert_eq!(meta["other_income_net_minor"], "5000000");
    assert_eq!(meta["pack_sha256"], pack.pack_sha256());
    assert_eq!(meta["rule_snapshot_hash"], pack.rule_snapshot_hash());
    assert_eq!(canonicalize_jcs_string(&meta)?, d.metadata_json);
    Ok(())
}
