//! Fast encrypted SQLite smoke from production generation through signed queue and receipt replay.
use super::journal_host;
use crate::api::*;
use aifina_authz::TrustedMfaEvidence;
use aifina_core::{CommandReceiptId, TaxId, canonicalize_jcs_string};
use aifina_ports::{CommandEnvelope, HumanActorProof};
use aifina_store_sqlite::adapters::ru_tks::{
    approval::{ABILITY, Approval},
    submission_orchestrator::SUBMIT,
};
use aifina_testkit::{document_scenario::Call, vat_scenario::fixtures::seed_ru_vat_sql};
use base64::{Engine, engine::general_purpose::STANDARD};
use journal_host::envelope;
use serde_json::{Value, json};
use sha2::Digest;
#[tokio::test]
async fn tks_smoke_signed_queue_replays_one_receipt() -> Result<(), Box<dyn std::error::Error>> {
    let (_root, _dir, _seal, org, init) = journal_host::initialize().await?;
    let core = init.core;
    let engine = &core.engine;
    let now = jiff::Timestamp::now().as_second();
    let archive = aifina_pack_ru_pack_builder::release_candidate::prepare_release(
        "2026.9.1",
        aifina_testkit::tax_bundle::country_component()?,
    )?;
    let (manifest, mut data) = archive.parse()?;
    let schema = data.forms["KND1151001"].schema.clone();
    data.schemas.insert(schema, r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="return" type="xs:string"/></xs:schema>"#.into());
    let pack = aifina_testkit::tax_bundle::Release {
        root: "{}".into(),
        version: manifest.version.to_string(),
        request: Value::Null,
        digest: hex::encode(sha2::Sha256::digest(&archive.manifest)),
    };
    let tx = engine.host.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES (?1,1000,'Test','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()])?;
    tx.conn()?
        .execute_batch(&seed_ru_vat_sql(&org, &pack, false)?)?;
    let ctx = engine
        .local_tenant_context(CommandReceiptId::generate())
        .map_err(|e| e.to_string())?;
    tx.conn()?.execute("INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,module_bytes,pack_bytes,trust_state_jcs) SELECT ?1,?2,?3,'pack.ru.vat.2026',j.id,?4,?5,'fixture','ACTIVE',1000,p.id,?6,?7,?8,X'504B','{}' FROM tax_jurisdiction j JOIN regc_package p ON p.manifest_hash=?5 WHERE j.iso_code='RU' AND j.valid_to IS NULL", (TaxId::generate().as_str(),ctx.tenant_id.as_str(),org.as_str(),&pack.version,&pack.digest,std::str::from_utf8(&archive.manifest)?,canonicalize_jcs_string(&data)?,&archive.module))?;
    let regime = TaxId::generate();
    let unit = TaxId::generate();
    tx.conn()?.execute("INSERT INTO tax_regime(id,org_id,created_at,code,name_i18n,payer_kinds,compatible_with,pack_install_id,jurisdiction_id,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json) SELECT ?1,org_id,1,'ru_osno_vat_22','{}','[]','[]',id,jurisdiction_id,'OSNO','INDIRECT_VAT_GST','ACCRUAL','FULL_CREDIT','QUARTERLY','2026-01-01',1,'{}' FROM tax_pack_install WHERE org_id=?2", (regime.as_str(),org.as_str()))?;
    tx.conn()?.execute("INSERT INTO tax_filing_unit(id,tenant_id,org_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,effective_from,recorded_at_ms,coa_profile_ref) SELECT ?1,tenant_id,org_id,jurisdiction_id,?2,'RUB',2,'2026-01-01',1,'rsbu_94n' FROM tax_pack_install WHERE org_id=?3",(unit.as_str(),regime.as_str(),org.as_str()))?;
    tx.conn()?.execute("INSERT INTO tax_period_lock(id,org_id,filing_unit_id,reporting_period,period_start,period_end,lock_status,pack_sha256,rule_snapshot_hash) VALUES(?1,?2,?3,'2026-Q2','2026-04-01','2026-06-30','OPEN',?4,?4)",(TaxId::generate().as_str(),org.as_str(),unit.as_str(),&pack.digest))?;
    tx.commit()?;
    let read = async |key: &str, body: Value| -> Result<Value, String> {
        (callbacks!(query, core))(key, body).await
    };
    let generate = Call::new(
        "tax.compile_return",
        "generate",
        json!({"filingUnitId":unit,"period":"2026-Q2","formCode":"KND1151001"}),
    );
    let snap = dispatch_command(&core, envelope(&org, generate)?)
        .await?
        .aggregate_id;
    let target = json!({"returnId":snap});
    let prepared: Value = read("ru.tks.prepare", target.clone()).await?;
    let export: Value = read("ru.tks.export", target).await?;
    assert_eq!(export["xmlB64"], prepared["xmlB64"]);
    assert!(
        STANDARD
            .decode(export["pdfB64"].as_str().ok_or("missing PDF")?)?
            .starts_with(b"%PDF-")
    );
    let body = json!({"returnId":snap,"authorityCode":"7701","signatureB64":STANDARD.encode(include_bytes!("../../tests/fixtures/tax_return_signature.der"))});
    let cmd = || CommandEnvelope {
        command_key: SUBMIT.into(),
        idempotency_key: "signed-return-smoke-001".into(),
        payload: body.clone(),
    };
    let dispatch = || engine.command_bus.dispatch(&ctx, cmd());
    let refused = dispatch().await.expect_err("missing human approval");
    assert_eq!(refused.status, 403);
    assert_eq!(read("ru.tks.outbox", json!({})).await?, json!([]));
    let proof = HumanActorProof {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        proof_token: "verified-smoke".into(),
        issued_at_epoch_seconds: now,
        max_age_seconds: 300,
    };
    let ev = TrustedMfaEvidence {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        issued_at_epoch_seconds: now,
        factor_kind: "webauthn_passkey".into(),
        verified: true,
        payment_scope: None,
        bound_operation: Some(ABILITY.into()),
        bound_account: None,
        bound_amount_minor: None,
    };
    let approved = || Approval::verify(&ctx, &body, proof.clone(), &ev, false, now);
    let receipt = approved()?.run(dispatch()).await?;
    let replay = approved()?.run(dispatch()).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, receipt.cmd_receipt_id);
    assert_eq!(replay.data, receipt.data);
    let rows = read("ru.tks.outbox", json!({})).await?;
    assert_eq!(rows.as_array().map(Vec::len), Some(1));
    assert_eq!(rows[0]["state"], "QUEUED");
    assert_eq!(rows[0]["snapshot_id"], snap);
    use aifina_store_sqlite::engines::tks::delivery::{Claim, DeliveryStore, Transition};
    let id = TaxId::parse(rows[0]["id"].as_str().ok_or("missing submission")?)?;
    let relay =
        aifina_store_sqlite::adapters::ru_tks::SqliteDeliveryStore(&engine.host, &engine.authority);
    let reserved = relay
        .transition(&ctx, &id, Transition::Claim("ASTRAL_PLATFORM"), now * 1000)
        .await?;
    assert!(matches!(reserved, Claim::Send(_)));
    assert!(matches!(
        relay
            .transition(&ctx, &id, Transition::Claim("KONTUR_EXTERN"), now * 1000)
            .await?,
        Claim::Lookup
    ));
    let pdo = aifina_ports::TksPdoReceipt {
        submission_id: id.as_prefixed().clone(),
        operator_name: "ASTRAL_PLATFORM".into(),
        docflow_id: "operator-flow-17".into(),
        accepted_at_epoch_seconds: now,
    };
    relay
        .transition(
            &ctx,
            &id,
            Transition::Acknowledge(pdo.clone(), "vault://smoke".into()),
            now * 1000,
        )
        .await?;
    assert_eq!(
        read("ru.tks.pdo", json!({"submissionId":id})).await?,
        json!(pdo)
    );
    Ok(())
}
