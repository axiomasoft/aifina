//! File-backed posting, savepoint rollback and encrypted native recovery.
#![forbid(unsafe_code)]
#[expect(
    unused_macros,
    reason = "Typed receipts retain the full error and command identity"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{CommandReceiptId, OrgId, TenantCtx, TenantId, jcs_sha256_hex};
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, metadata::posting_hooks::trace_savepoint},
    rusqlite::{self, Connection},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::{
    document_scenario::Call,
    license::{signed_license, test_signing_key},
    posting_recovery_scenario::*,
};
use flutter_rust_bridge::RustOpaqueNom;
use serde_json::json;

fn organization(db: &Connection, c: &TenantCtx) -> Res {
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[c.org_id.as_str(),c.tenant_id.as_str()])?;
    Ok(())
}
fn catalog(db: &Connection) -> Res<Vec<String>> {
    let keys=db.prepare("SELECT t.name||':'||group_concat(f.[from],',' ORDER BY seq)||'>'||f.[table]||':'||group_concat(f.[to],',' ORDER BY seq)
 FROM sqlite_schema t, pragma_foreign_key_list(t.name) f WHERE t.name IN ('doc_header','doc_line','fin_journal_corr_pair','ext_plugin_org')
 GROUP BY t.name,f.id ORDER BY 1")?.query_map([],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(keys, PARENTS);
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(
        db.prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none()
    );
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    Ok(db.prepare("SELECT sql FROM sqlite_schema WHERE tbl_name IN ('doc_header','doc_line','fin_journal_corr_pair','ext_plugin_org','ext_plugin','fin_journal_line') AND type='table' ORDER BY name")?.query_map([],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
}
fn read(db: &Connection, c: &TenantCtx, sql: &str) -> rusqlite::Result<Vec<String>> {
    db.prepare(sql)?
        .query_map([c.org_id.as_str()], |r| r.get(0))?
        .collect()
}
async fn upgrade(c: &TenantCtx, fresh: &[String]) -> Res {
    let dir = tempfile::tempdir()?;
    let key = zeroize::Zeroizing::new([67; 32]);
    let open = || {
        SqliteLifecycleHost::open(
            dir.path().join("prior.db"),
            &key,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )
    };
    let host = open()?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute_batch(&sqlite_predecessor()?)?;
    organization(db, c)?;
    db.execute_batch(&history(c)?)?;
    let before = read(db, c, HISTORY)?;
    assert_eq!(before.len(), 1);
    tx.commit()?;
    for _ in 0..2 {
        let tx = host.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        tx.commit()?;
    }
    drop(host);
    let host = open()?;
    let tx = host.begin_immediate_write().await?;
    assert_eq!(catalog(tx.conn()?)?, fresh);
    assert_eq!(
        jcs_sha256_hex(&read(tx.conn()?, c, HISTORY)?)?,
        jcs_sha256_hex(&before)?
    );
    tx.commit()?;
    Ok(())
}
async fn batch(host: &SqliteLifecycleHost, sql: &str) -> Res {
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute_batch(sql)?;
    tx.commit()?;
    Ok(())
}

async fn check(
    host: &SqliteLifecycleHost,
    c: &TenantCtx,
    id: &str,
    receipt: Option<&str>,
) -> Res<(String, String)> {
    let (business,ids,acks,effects,anchors)=host.with_tenant_reader(
        c,
        |e|aifina_core::ProblemDetails::from_code("aifina.infra.sqlite_read_failed",e.to_string()),
        |db,actor|{
            let rows=|sql|read(db,actor,sql).map_err(|e|aifina_core::ProblemDetails::from_code("aifina.infra.sqlite_read_failed",e.to_string()));
            let receipts = "SELECT cmd_receipt_id FROM local_cmd_receipt WHERE org_id=$1 AND command_type='doc.primary.post'";
            let outbox = "SELECT id FROM sync_outbox WHERE org_id=$1 AND item_type='doc.primary.post'";
            let numbers = "SELECT CAST(last_number AS TEXT) FROM sys_doc_sequence WHERE json_extract(series_key,'$[0]')=$1";
            Ok((rows(BUSINESS)?,rows(IDENTITIES)?,rows(receipts)?,rows(outbox)?,rows(numbers)?))
        }).await?;
    let digest = outcome(&business, id, receipt.is_some())?;
    let expected = receipt.into_iter().collect::<Vec<_>>();
    assert_eq!(acks, expected);
    assert_eq!(effects, expected);
    assert_eq!(anchors, if receipt.is_some() { vec!["1"] } else { vec![] });
    assert_eq!(ids.len(), if receipt.is_some() { 20 } else { 0 });
    Ok((digest, jcs_sha256_hex(&(ids, acks, effects))?))
}
async fn reopen(
    core: RustOpaqueNom<AifinaLocalCore>,
    dir: &str,
    org: &OrgId,
    seal: &str,
) -> Res<RustOpaqueNom<AifinaLocalCore>> {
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

#[tokio::test]
async fn atomic_post_and_encrypted_replay() -> Res {
    let (_root, dir, seal, org, init) = journal_host::initialize().await?;
    let mut core = init.core;
    let (host, bus, q, c) = core.settlement_ports();
    let c = c?;
    let sibling = TenantCtx {
        org_id: OrgId::generate(),
        ..c.clone()
    };
    let other = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        ..c.clone()
    };
    let concurrent = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        ..c.clone()
    };
    let tx = host.begin_immediate_write().await?;
    let fresh = catalog(tx.conn()?)?;
    tx.conn()?.execute_batch(&plugins()?)?;
    for actor in [&c, &sibling, &other, &concurrent] {
        organization(tx.conn()?, actor)?;
        tx.conn()?.execute_batch(&install(&actor.org_id))?;
    }
    tx.commit()?;
    upgrade(&c, &fresh).await?;
    for peer in [&sibling, &other, &concurrent] {
        send(
            bus,
            peer,
            Call::new(
                "lic.envelope.override",
                "license-peer",
                serde_json::from_str(&signed_license(&test_signing_key())?)?,
            ),
        )
        .await?;
    }
    let post = draft(bus, &c, DOC).await?;
    let control = draft(bus, &sibling, SIBLING).await?;
    let serial = draft(bus, &other, DOC).await?;
    let tenant = draft(bus, &concurrent, DOC).await?;
    for (actor, foreign, id) in [
        (&c, &control, DOC),
        (&sibling, &post, SIBLING),
        (&other, &control, DOC),
    ] {
        isolated(bus, &q, actor, foreign).await?;
        check(host, actor, id, None).await?;
    }
    let clean = send(bus, &other, serial).await?;
    assert!(!clean.idempotency_replayed);
    let clean_state = check(host, &other, DOC, Some(clean.cmd_receipt_id.as_str())).await?;
    let forged = TenantCtx {
        tenant_id: c.tenant_id.clone(),
        ..other.clone()
    };
    let err = send(bus, &forged, post.clone())
        .await
        .err()
        .ok_or("foreign replay")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "aifina.authz.access_denied")
    );
    batch(host,"CREATE TEMP TRIGGER stop_receipt AFTER INSERT ON local_cmd_receipt WHEN NEW.command_type='doc.primary.post' AND (SELECT count(*) FROM fin_journal_line WHERE org_id=NEW.org_id)=16 AND EXISTS(SELECT 1 FROM sync_outbox WHERE org_id=NEW.org_id AND idempotency_key=NEW.idempotency_key) BEGIN SELECT RAISE(ABORT,'before_commit'); END;").await?;
    let e = send(bus, &c, post.clone())
        .await
        .err()
        .ok_or("commit unexpectedly succeeded")?;
    assert_eq!(
        (e.status, e.code.as_str(), e.detail.as_str()),
        (500, "aifina.infra.sqlite_write_failed", "before_commit")
    );
    check(host, &c, DOC, None).await?;
    batch(host, "DROP TRIGGER stop_receipt").await?;
    for (case, status, code) in FAILURES {
        batch(host, &replace(case)?).await?;
        let (result, log) =
            trace_savepoint(case == Case::Cleanup, send(bus, &c, post.clone())).await;
        let e = result.err().ok_or("guest unexpectedly accepted")?;
        assert_eq!(
            (e.status, e.code.as_str(), e.retryable),
            (status, code, case == Case::Epoch),
            "{case:?} {e:?}"
        );
        trace(case, &log);
        check(host, &c, DOC, None).await?;
        assert_eq!(
            check(host, &other, DOC, Some(clean.cmd_receipt_id.as_str())).await?,
            clean_state
        );
    }
    drop(q);
    core = reopen(core, &dir, &org, &seal).await?;
    let (host, bus, _, _) = core.settlement_ports();
    check(host, &c, DOC, None).await?;
    batch(host, &replace(Case::Healthy)?).await?;
    let barrier = tokio::sync::Barrier::new(4);
    let tx = host.begin_immediate_write().await?;
    let run = async |actor: &TenantCtx, call: Call| {
        barrier.wait().await;
        trace_savepoint(false, send(bus, actor, call)).await
    };
    let ((first, left), (second, right), (peer, third), released) = tokio::join!(
        run(&c, post.clone()),
        run(&c, post.clone()),
        run(&concurrent, tenant),
        async {
            barrier.wait().await;
            tokio::task::yield_now().await;
            tx.commit()
        }
    );
    released?;
    let (first, second, peer) = (first?, second?, peer?);
    assert_ne!(first.idempotency_replayed, second.idempotency_replayed);
    assert_eq!(first.cmd_receipt_id, second.cmd_receipt_id);
    assert!(!peer.idempotency_replayed);
    for (r, log) in [(&first, left), (&second, right), (&peer, third)] {
        if r.idempotency_replayed {
            assert!(log.is_empty())
        } else {
            trace(Case::Healthy, &log)
        }
    }
    let receipt = first.cmd_receipt_id.as_str();
    CommandReceiptId::parse(receipt)?;
    let state = check(host, &c, DOC, Some(receipt)).await?;
    assert_eq!(clean_state.0, state.0);
    assert_eq!(
        check(host, &concurrent, DOC, Some(peer.cmd_receipt_id.as_str()))
            .await?
            .0,
        state.0
    );
    let sibling_post = send(bus, &sibling, control).await?;
    check(
        host,
        &sibling,
        SIBLING,
        Some(sibling_post.cmd_receipt_id.as_str()),
    )
    .await?;
    core = reopen(core, &dir, &org, &seal).await?;
    let replay = dispatch_command(&core, journal_host::envelope(&org, post)?).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, receipt);
    assert_eq!(replay.aggregate_id, DOC);
    let (host, _, q, _) = core.settlement_ports();
    assert_eq!(
        view(&q, &c, "doc.header", json!({"docId":DOC})).await?["total"],
        json!({"minor":"12200000","currency":"USD"})
    );
    assert_eq!(check(host, &c, DOC, Some(receipt)).await?, state);
    assert_eq!(
        check(host, &other, DOC, Some(clean.cmd_receipt_id.as_str())).await?,
        clean_state
    );
    let tx = host.begin_immediate_write().await?;
    assert_eq!(catalog(tx.conn()?)?, fresh);
    tx.commit()?;
    eprintln!("native serial/recovered business JCS {}", state.0);
    shutdown_graceful(&core, 5000).await?;
    Ok(())
}
