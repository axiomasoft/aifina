//! Apply a signed update against encrypted, filed evidence through the native transport.
use crate::api::*;
use aifina_core::{TaxId, canonicalize_jcs_string};
use aifina_testkit::{
    document_scenario::Call,
    tax_bundle::{DOCUMENT, catalog_sql, dated_release, release},
};
use serde_json::{Value, json};
#[macro_use]
#[path = "../../tests/support/journal_host.rs"]
mod journal_host;
use journal_host::envelope;

#[tokio::test]
async fn law_watch_signed_update_preserves_filed_evidence() -> Result<(), Box<dyn std::error::Error>>
{
    let (_root, _dir, _seal, org, init) = journal_host::initialize().await?;
    let core = init.core;
    let host = &core.engine.host;
    let write = async |call: Call| -> Result<(String, bool), String> {
        (callbacks!(dispatch, core, org))(call).await
    };
    let read = async |key: &str, body: Value| -> Result<Value, String> {
        (callbacks!(query, core))(key, body).await
    };
    let at = jiff::Timestamp::now().as_second();
    let first = release(at, 1, 101)?;
    let next = dated_release(at, 2, 201, "2026-03-01", 2)?;
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES (?1,1000,'Test','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()])?;
    tx.conn()?
        .execute_batch(&catalog_sql(&org, &[&first, &next])?)?;
    tx.commit()?;
    let (installed, _) = write(Call::new("tax.install_pack", "original", first.request)).await?;
    let (unit,_)=write(Call::new("tax.provision_filing_unit","unit",json!({"packCode":"general","preset":"general","period":"2026-03","start":"2026-03-01","end":"2026-03-31"}))).await?;
    let (event, _) = write(Call::new(
        "tax.commit",
        "posted",
        json!({"filingUnitId":unit,"sourceDocId":DOCUMENT}),
    ))
    .await?;
    let snapshot = TaxId::generate();
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    let filed = r#"{"boxes":{"net":{"currency":"USD","minor":"101"}}}"#;
    let hash = aifina_core::jcs_sha256_hex(&serde_json::from_str::<Value>(filed)?)?;
    conn.execute("INSERT INTO tax_return_snapshot(id,org_id,filing_unit_id,form_code,reporting_period,status,cel_critical_refusal_count,pack_id,pack_sha256,rule_snapshot_hash,regional_overlays_jcs,engine_version,xsd_sha256,cel_rules_sha256,knowledge_cutoff_at,input_snapshot_jcs,input_snapshot_sha256,exported_stale_pack) SELECT ?1,org_id,filing_unit_id,'general',reporting_period,'FILED_LOCKED',0,?2,pack_sha256,rule_snapshot_hash,'[]','1',?3,?3,recorded_at_ms,?4,?3,0 FROM tax_event WHERE org_id=?5 AND id=?6", (snapshot.as_str(),&installed,&hash,filed,org.as_str(),&event))?;
    conn.execute_batch(aifina_testkit::tax_scenario::SEAL)?;
    tx.commit()?;
    let mut invalid = next.request.clone();
    let mut signed: Value = serde_json::from_value(invalid["metadata"]["targets"].clone())
        .and_then(|s: String| serde_json::from_str(&s))?;
    signed["signatures"][0]["sig"] = json!("00".repeat(64));
    invalid["metadata"]["targets"] = json!(canonicalize_jcs_string(&signed)?);
    let apply = "tax.regcontent.apply_bundle";
    let refusal = write(Call::new(apply, "invalid", invalid))
        .await
        .expect_err("bad signature accepted");
    assert!(refusal.contains("aifina.tax.tuf_invalid"), "{refusal}");
    let tx = host.begin_immediate_write().await?;
    let counts = |conn: &aifina_store_sqlite::rusqlite::Connection| {
        conn.query_row("SELECT (SELECT COUNT(*) FROM tax_pack_install),(SELECT COUNT(*) FROM tax_amendment_proposal),(SELECT COUNT(*) FROM tax_return_snapshot)",[],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?)))
    };
    assert_eq!(counts(tx.conn()?)?, (1, 0, 1));
    tx.commit()?;
    write(Call::new(apply, "valid", next.request)).await?;
    let proposals: Value = read("tax.amendment_proposals", json!({"eventId":event})).await?;
    assert_eq!(proposals.as_array().map(Vec::len), Some(1));
    assert_eq!(proposals[0]["pack_sha256"], first.digest);
    let tx = host.begin_immediate_write().await?;
    assert_eq!(counts(tx.conn()?)?, (2, 1, 2));
    let (old,bytes,new,draft):(String,String,String,String)=tx.conn()?.query_row("SELECT s.pack_sha256,s.input_snapshot_jcs,d.pack_sha256,d.input_snapshot_jcs FROM tax_return_snapshot s JOIN tax_return_snapshot d ON d.org_id=s.org_id AND d.base_snapshot_id=s.id WHERE s.id=?1 AND d.status='DRAFT_CHECKED'",[snapshot.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    assert_eq!(
        (old, bytes.as_bytes(), new),
        (first.digest, filed.as_bytes(), next.digest)
    );
    let draft: Value = serde_json::from_str(&draft)?;
    assert_eq!(
        draft["adjustments"][0]["liabilityDelta"],
        json!({"minor":"100","currency":"USD"})
    );
    assert_eq!(draft["adjustments"][0]["proposalId"], proposals[0]["id"]);
    tx.commit()?;
    Ok(())
}
