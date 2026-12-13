//! Encrypted file upgrade, admitted native writer and cold archive replay.
#![forbid(unsafe_code)]
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantCtx, TenantId, canonicalize_jcs_string};
use aifina_store_sqlite::{adapters::apply_data_plane_migrations, rusqlite::Connection};
use aifina_testkit::{
    archive_evidence_scenario::SCHEDULE,
    archive_retention_scenario::{LONG, PARENTS, PREDECESSOR, Res, VIEW},
    archive_upgrade_scenario::*,
    document_scenario::Call,
    license::{signed_license, test_signing_key},
    ocr_attachment_scenario::send,
};
use journal_host::*;
use serde_json::json;
type Core = flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>;

fn schema(db: &Connection) -> Res<Vec<String>> {
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    let keys=db.prepare("SELECT t.name||':'||group_concat(f.[from],',' ORDER BY f.seq)||'>'||f.[table]||':'||group_concat(f.[to],',' ORDER BY f.seq)
      FROM sqlite_schema t,pragma_foreign_key_list(t.name) f WHERE t.type='table' AND t.name GLOB 'doc_archive_*'
      GROUP BY t.name,f.id ORDER BY 1")?.query_map([],|r|r.get(0))?.collect::<Result<Vec<String>,_>>()?;
    assert_eq!(keys, PARENTS);
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    Ok(db.prepare("SELECT sql FROM sqlite_schema WHERE tbl_name GLOB 'doc_archive_*' AND sql IS NOT NULL AND type IN ('table','index','trigger') ORDER BY name")?.query_map([],|r|r.get(0))?.collect::<Result<_,_>>()?)
}

fn check_original(db: &Connection, c: &TenantCtx) -> Res {
    original(db.query_row(ORIGINAL, [c.org_id.as_str()], |r| r.try_into())?)
}

fn snapshot(db: &Connection, c: &TenantCtx, until: &str) -> Res<Vec<Record>> {
    let org = c.org_id.as_str();
    check_original(db, c)?;
    let counts: (i64, i64, i64, i64, i64) = db.query_row(COUNTS, [org], |r| r.try_into())?;
    assert_eq!(counts, (1, 2, 0, 2, 1));
    let rows = db
        .prepare(RECORDS)?
        .query_map([org], |r| r.try_into())?
        .collect::<Result<Vec<Record>, _>>()?;
    records(&rows, until)?;
    let digest: String = db.query_row(
        "SELECT lower(hex(manifest_blake3)) FROM doc_archive_manifest WHERE org_id=?1 AND id=?2",
        [org, LONG],
        |r| r.get(0),
    )?;
    assert_eq!(digest, DIGEST);
    let jobs = db
        .prepare(SCHEDULE)?
        .query_map([org], |r| r.try_into())?
        .collect::<Result<Vec<_>, _>>()?;
    schedule(jobs, &rows[1].0)?;
    Ok(rows)
}

async fn reopen(core: Core, dir: &str, seal: &str, org: &OrgId) -> Res<Core> {
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    Ok(open_local_core(
        dir.into(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal.into(),
    )
    .await?)
}

async fn upgrade(core: &Core, all: [&TenantCtx; 3]) -> Res<Vec<String>> {
    let host = core.settlement_ports().0;
    let clean = {
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        let clean = schema(db)?;
        db.execute_batch(PREDECESSOR)?;
        db.execute_batch("DROP TABLE custody_blob")?;
        for c in all {
            db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[c.org_id.as_str(),c.tenant_id.as_str()])?;
            db.execute_batch(&predecessor(c, c.org_id == all[0].org_id, false)?)?;
            check_original(db, c)?;
        }
        tx.commit()?;
        clean
    };
    for _ in 0..2 {
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        apply_data_plane_migrations(db)?;
        assert_eq!(schema(db)?, clean);
        for c in all {
            check_original(db, c)?;
        }
        tx.commit()?;
    }
    Ok(clean)
}

async fn cut(core: &Core, c: &TenantCtx) -> Res {
    let (host, bus, _, _) = core.settlement_ports();
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute_batch(
        "CREATE TRIGGER cut_archive BEFORE INSERT ON local_cmd_receipt
     WHEN NEW.command_type='docs.archive.seal'
     AND (SELECT count(*) FROM doc_archive_artifact WHERE org_id=NEW.org_id)=2
     AND EXISTS(SELECT 1 FROM sys_outbox WHERE org_id=NEW.org_id AND topic='docs.archive.restamp')
     BEGIN SELECT RAISE(ABORT,'cut after archive scheduling'); END;",
    )?;
    tx.commit()?;
    let e = send(bus, c, &initial()).await.err().ok_or("missing cut")?;
    assert_eq!(
        (e.status, e.code.as_str(), e.detail.as_str()),
        (
            500,
            "aifina.infra.sqlite_write_failed",
            "cut after archive scheduling"
        )
    );
    Ok(())
}

async fn run(core: &Core, all: [&TenantCtx; 3]) -> Res<(Committed, Vec<Record>)> {
    let [owner, sibling, foreign] = all;
    let (host, bus, q, _) = core.settlement_ports();
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let counts: (i64, i64, i64, i64, i64) =
        db.query_row(COUNTS, [owner.org_id.as_str()], |r| r.try_into())?;
    assert_eq!(counts, (0, 0, 0, 0, 0));
    assert!(
        !db.prepare(
            "SELECT 1 FROM local_cmd_receipt WHERE org_id=?1 AND command_type='docs.archive.seal'"
        )?
        .exists([owner.org_id.as_str()])?
    );
    db.execute_batch("DROP TRIGGER cut_archive")?;
    tx.commit()?;
    for c in [sibling, foreign] {
        let activation = Call::new(
            "lic.envelope.override",
            "activate",
            serde_json::from_str(&signed_license(&test_signing_key())?)?,
        );
        send(bus, c, &activation).await?;
    }
    serial(bus, &q, sibling).await?;
    independent(bus, &q, foreign).await?;
    let gate = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let r = concurrent(bus, &q, owner, async |call: Call| {
        let gate = gate.clone();
        let core = core.clone();
        let writer = owner.clone();
        Ok(tokio::spawn(async move {
            gate.wait().await;
            send(core.settlement_ports().1, &writer, &call).await
        })
        .await?)
    })
    .await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let rows = snapshot(db, owner, "2101-12-31")?;
    snapshot(db, sibling, "2101-12-31")?;
    snapshot(db, foreign, "2032-12-31")?;
    tx.commit()?;
    Ok((r, rows))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn archived_originals_survive_upgrade_and_competing_holds() -> Res {
    let (_tmp, dir, seal, org, init) = initialize().await?;
    let core = init.core;
    let owner = core.settlement_ports().3?;
    let mut sibling = owner.clone();
    sibling.org_id = OrgId::generate();
    let mut foreign = owner.clone();
    foreign.org_id = OrgId::generate();
    foreign.tenant_id = TenantId::generate();
    let all = [&owner, &sibling, &foreign];
    let clean = upgrade(&core, all).await?;
    cut(&core, &owner).await?;
    let core = reopen(core, &dir, &seal, &org).await?;
    let (r, before) = run(&core, all).await?;
    let core = reopen(core, &dir, &seal, &org).await?;
    let (host, bus, q, _) = core.settlement_ports();
    for _ in 0..2 {
        let tx = host.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        assert_eq!(schema(tx.conn()?)?, clean);
        assert_eq!(snapshot(tx.conn()?, &owner, "2101-12-31")?, before);
        tx.commit()?;
    }
    replay(bus, &q, &owner, &r).await?;
    let page: serde_json::Value = (callbacks!(query, core))(VIEW, json!({"id":LONG})).await?;
    assert_eq!(page["documentId"], LONG);
    let bad = dispatch_command(&core, envelope(&foreign.org_id, initial())?)
        .await
        .err()
        .ok_or("foreign envelope")?;
    assert_eq!(
        (bad.status, bad.code.as_str()),
        (403, "aifina.auth.org_mismatch")
    );
    for c in all {
        content(
            core.statement_custody(),
            &c.org_id,
            c.org_id != foreign.org_id,
        )
        .await?;
    }
    let tx = host.begin_immediate_write().await?;
    assert_eq!(snapshot(tx.conn()?, &owner, "2101-12-31")?, before);
    snapshot(tx.conn()?, &foreign, "2032-12-31")?;
    tx.commit()?;
    isolation(bus, &q, &owner, [&sibling, &foreign]).await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let e = db
        .execute(
            "UPDATE doc_archive_manifest SET retain_until='2032-12-31' WHERE org_id=?1 AND id=?2",
            [org.as_str(), LONG],
        )
        .err()
        .ok_or("shortening")?;
    assert_eq!(e.sqlite_error().map(|e| e.extended_code), Some(1811));
    assert_eq!(e.to_string(), "ERR_WORM_IMMUTABLE");
    let e=db.execute("INSERT INTO doc_archive_evidence(org_id,id,artifact_id,cades_signature_id,evidence_seq,cms_der,restamped_at_ms)
        VALUES(?1,'evd_01J00000000000000000000001',?2,'doc_01J00000000000000000000090',1,X'01',1000)",
        [foreign.org_id.as_str(),&before[1].0]).err().ok_or("foreign artifact")?;
    assert_eq!(e.sqlite_error().map(|e| e.extended_code), Some(787));
    for c in all {
        let counts: (i64, i64, i64, i64, i64) =
            db.query_row(FINAL, [c.org_id.as_str()], |r| r.try_into())?;
        assert_eq!(counts, (2, 4, 0, 4, 1));
    }
    assert_eq!(schema(db)?, clean);
    tx.commit()?;
    shutdown_graceful(&core, 5000).await?;
    Ok(())
}
