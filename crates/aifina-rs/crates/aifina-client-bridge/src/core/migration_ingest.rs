//! Exercise native custody, isolated worker, command receipt and durable staging together.
#[path = "../../../aifina-migration/tests/common/extractor_archive.rs"]
mod extractor_archive;
use super::journal_host::{envelope, initialize};
use aifina_core::CommandReceiptId;
use aifina_migration::ingest::staging::INGEST;
use aifina_ports::FileCustodyPort;
use aifina_testkit::document_scenario::Call;
use serde_json::json;

#[tokio::test]
async fn migration_ingest_replay_preserves_original_and_deduplicates_rows()
-> Result<(), Box<dyn std::error::Error>> {
    let (_root, _dir, _seal, org, init) = initialize().await?;
    let engine = &init.core.engine;
    let ctx = engine.local_tenant_context(CommandReceiptId::generate())?;
    let tx = engine.host.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",(org.as_str(),ctx.tenant_id.as_str()))?;
    tx.commit()?;
    let xml=b"<Message FormatVersion='1.5'><Body><Document.Sale><Ref>456</Ref><Amount>123.45</Amount></Document.Sale></Body></Message>";
    let original = engine
        .cas
        .put_immutable_blob(&org, xml, "application/xml", "migration-example")
        .await?;
    let body = json!({"source":"enterprise_data","topology":"ACCOUNTING_SINGLE","blobRef":original.blob_ref});
    let send = async |key: &str, body: serde_json::Value| {
        let cmd = envelope(&org, Call::new(INGEST, key, body))?;
        crate::api::dispatch_command(&init.core, cmd)
            .await
            .map_err(|p| p.to_string())
    };
    let first = send("migration-ingest-first", body.clone()).await?;
    let replay = send("migration-ingest-first", body.clone()).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(first.aggregate_id, replay.aggregate_id);
    send("migration-ingest-second", body.clone()).await?;
    let malformed = engine
        .cas
        .put_immutable_blob(
            &org,
            b"<broken",
            "application/xml",
            "migration-ingest-invalid",
        )
        .await?;
    for (key, reference) in [
        ("migration-ingest-invalid", malformed.blob_ref.0),
        (
            "migration-ingest-missing",
            format!("vault://sha256/{}", "0".repeat(64)),
        ),
    ] {
        let mut bad = body.clone();
        bad["blobRef"] = reference.into();
        assert!(send(key, bad).await.is_err());
    }
    let sheet = extractor_archive::workbook()?;
    let workbook = engine
        .cas
        .put_immutable_blob(&org, &sheet, "application/octet-stream", "control-osv")
        .await?;
    for (key, reference, separate) in [
        (
            "migration-loose",
            original.blob_ref.clone(),
            Some(workbook.blob_ref),
        ),
        (
            "migration-dump",
            {
                let dump = extractor_archive::archive(&[
                    ("EnterpriseData.xml", xml),
                    ("trial.xlsx", &sheet),
                ])?;
                engine
                    .cas
                    .put_immutable_blob(&org, &dump, "application/zip", "data-dump")
                    .await?
                    .blob_ref
            },
            None,
        ),
    ] {
        send(key,json!({"source":"zero_epf","topology":"ACCOUNTING_SINGLE","blobRef":reference,"workbookRef":separate})).await?;
    }
    let archive = extractor_archive::afmig("EXTRACTED", false, false)?;
    let private = engine
        .cas
        .put_immutable_blob(&org, &archive, "application/zip", "private-archive")
        .await?;
    send(
        "migration-ingest-private",
        json!({
            "source":"afmig","topology":"ACCOUNTING_SINGLE","blobRef":private.blob_ref
        }),
    )
    .await?;
    let tx = engine.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM imp_batch WHERE org_id=?1 AND source='enterprise_data'",
            [org.as_str()],
            |r| r.get::<_, i64>(0)
        )?,
        2
    );
    let mut stmt=db.prepare("SELECT b.archive_vaulter_ref,r.raw FROM imp_row r JOIN imp_batch b ON b.org_id=r.org_id AND b.id=r.batch_id WHERE r.org_id=?1 AND b.source='enterprise_data'")?;
    let mut rows = stmt.query([org.as_str()])?;
    let row = rows.next()?.ok_or("missing staged document")?;
    assert_eq!(row.get::<_, String>(0)?, original.blob_ref.0);
    let raw: serde_json::Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
    assert_eq!(raw["amount"], json!({"minor":"12345","currency":"RUB"}));
    assert!(rows.next()?.is_none());
    let balances: i64 = db.query_row(
        "SELECT count(*) FROM imp_row r JOIN imp_batch b ON r.batch_id=b.id AND b.org_id=r.org_id
         WHERE b.source='zero_epf' AND b.org_id=?1",
        [org.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(balances, 2);
    let id: String = db.query_row(
        "SELECT id FROM pii_vault_subject WHERE org_id=?1",
        [org.as_str()],
        |r| r.get(0),
    )?;
    let raw: String = db.query_row(
        "SELECT raw FROM imp_row WHERE org_id=?1 AND is_sensitive=1",
        [org.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&raw)?,
        json!({"subject_ulid":id})
    );
    let slots: i64 = db.query_row(
        "SELECT count(*) FROM pii_vault_cipher WHERE org_id=?1 AND subject_id=?2",
        (org.as_str(), &id),
        |r| r.get(0),
    )?;
    assert_eq!(slots, 2);
    Ok(())
}
