//! Encrypted predecessor, concurrent signed imports and interrupted receipt publication.
#![forbid(unsafe_code)]
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/legal_publisher.rs"]
mod publisher;
use aifina_client_bridge::{api::*, with_local_egress_port};
use aifina_core::{OrgId, PartyId, canonicalize_jcs_string};
use aifina_ports::{CustodyBlobRef, FileCustodyPort};
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, legal_evidence::*},
    local_vault_cas_adapter::LocalVaultCasAdapter,
    rusqlite::{Connection, params},
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::document_scenario::Call;
use journal_host::*;
use publisher::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{Arc, atomic::Ordering},
};
const PASSWORD: &str = "StoreTesting#2026!";
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn inspect<T>(dir: &str, f: impl FnOnce(&Connection) -> TestResult<T>) -> TestResult<T> {
    Ok(encrypted_connection::with_encrypted_conn(
        Path::new(dir),
        |db| f(db).map_err(|e| e.to_string()),
    )?)
}
fn catalog(db: &Connection) -> TestResult<Vec<String>> {
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    let mut stmt=db.prepare("SELECT m.name||':'||f.id||':'||f.seq||':'||f.[table]||':'||f.[from]||':'||f.[to]||':'||f.on_delete||':'||f.on_update
        FROM sqlite_schema m,pragma_foreign_key_list(m.name) f WHERE m.type='table'
        AND (m.name GLOB 'kk_legal_*' OR m.name='pty_due_diligence_check') ORDER BY 1")?;
    let rows = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    assert_eq!(rows.len(), 9);
    assert!(rows.iter().any(|r| r.contains("party_party:org_id:org_id")));
    assert!(rows.iter().any(|r| r.contains("party_party:party_id:id")));
    Ok(rows)
}

fn evidence(db: &Connection) -> TestResult {
    let mut docs = db.prepare(
        "SELECT revision,json_extract(evidence,'$.text') FROM kk_legal_doc_r0 ORDER BY revision",
    )?;
    let rows = docs
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        rows,
        [
            ("doc_01J00000000000000000000001".into(), "Clause 17".into()),
            ("doc_01J00000000000000000000002".into(), "Clause 23".into())
        ]
    );
    let counts:(i64,i64,i64)=db.query_row("SELECT (SELECT count(*) FROM kk_legal_norm_r1),(SELECT count(*) FROM kk_legal_toc_r2),(SELECT count(*) FROM kk_legal_cross_ref_edges)",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(counts, (2, 2, 1));
    for sql in [
        "UPDATE kk_legal_doc_r0 SET evidence='{}'",
        "DELETE FROM kk_legal_cross_ref_edges",
        "INSERT OR REPLACE INTO kk_legal_doc_r0 SELECT * FROM kk_legal_doc_r0",
    ] {
        let err = db.execute(sql, []).err().ok_or("unexpected success")?;
        assert_eq!(err.sqlite_error().map(|e| e.extended_code), Some(1811));
        assert_eq!(err.to_string(), "ERR_WORM_IMMUTABLE");
    }
    let fk=db.execute("INSERT INTO kk_legal_norm_r1 SELECT 'doc_01J00000000000000000000099',norm_id,valid_from,valid_to,published_at,evidence FROM kk_legal_norm_r1 LIMIT 1",[]).err().ok_or("unexpected success")?;
    assert_eq!(fk.sqlite_error().map(|e| e.extended_code), Some(787));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sealed_dossier_survives_aborted_native_receipt() -> TestResult {
    if std::env::var_os("AIFINA_DILIGENCE_SMOKE_CHILD").is_none() {
        return configured_child("sealed_dossier_survives_aborted_native_receipt");
    }
    let (_root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let party = PartyId::generate();
    let foreign = OrgId::generate();
    let reopen = async || {
        open_local_core(
            dir.clone(),
            org.to_string(),
            "in_memory_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.clone(),
        )
        .await
    };
    let (fresh, packs) = inspect(&dir, |db| {
        let tenant = format!("ten_{}", &org.as_str()[4..]);
        for o in [&org, &foreign] {
            db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",params![o.as_str(),tenant])?;
        }
        db.execute("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES(?1,?2,1,'org','Company','company','{}',1,0,'/')",[org.as_str(),party.as_str()])?;
        let mut packs = Vec::new();
        for pack in packages()? {
            db.execute(REGISTER, params![pack.id, pack.metadata, pack.hash])?;
            packs.push(pack.payload);
        }
        Ok((catalog(db)?, packs))
    })?;
    let core = reopen().await?;
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let import = |index: usize, tag: &str| {
        let cmd = envelope(&org, Call::new(IMPORT, tag, packs[index].clone()))?;
        let host = core.clone();
        let start = barrier.clone();
        Ok::<_, String>(tokio::spawn(async move {
            start.wait().await;
            dispatch_command(&host, cmd).await
        }))
    };
    let (first, second) = tokio::try_join!(import(0, "initial")?, import(0, "duplicate")?)?;
    for result in [first?, second?] {
        assert_eq!(result.aggregate_id, "pkg_01J00000000000000000000001");
        assert!(!result.idempotency_replayed);
    }
    let (same, conflict) = tokio::try_join!(import(0, "same")?, import(1, "conflict")?)?;
    assert_eq!(same?.aggregate_id, "pkg_01J00000000000000000000001");
    let e = conflict.err().ok_or("unexpected success")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    inspect(&dir, |db| {
        evidence(db)?;
        db.execute_batch("DROP INDEX ix_legal_doc_period;
            DROP TRIGGER kk_legal_doc_r0_no_replace;
            CREATE TRIGGER interrupt_receipt BEFORE INSERT ON local_cmd_receipt
            WHEN NEW.command_type='party.diligence.refresh' BEGIN SELECT RAISE(ABORT,'after seal'); END;")?;
        for _ in 0..2 {
            let tx = db.unchecked_transaction()?;
            apply_data_plane_migrations(&tx)?;
            tx.commit()?;
            assert_eq!(catalog(db)?, fresh);
            evidence(db)?;
        }
        Ok(())
    })?;
    let gateway = Arc::new(Gateway {
        pause: Some(tokio::sync::Barrier::new(2)),
        ..Default::default()
    });
    let core = reopen().await?;
    let refresh = || {
        envelope(
            &org,
            Call::new(
                REFRESH,
                "registry",
                json!({"as_of":"2026-03-15","party_id":party,"amount":{"minor":"43","currency":"RUB"},"prepayment":true}),
            ),
        )
    };
    let filters = canonicalize_jcs_string(&json!({"party_id":party}))?;
    let during = async {
        let barrier = gateway.pause.as_ref().ok_or("missing reader barrier")?;
        barrier.wait().await;
        let raw = query_metadata(&core, CHECK.into(), filters.clone()).await?;
        assert_eq!(
            serde_json::from_str::<Value>(&raw)?,
            json!({"partyId":party,"disposition":"Incomplete"})
        );
        barrier.wait().await;
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    let interrupted = with_local_egress_port(gateway.clone(), dispatch_command(&core, refresh()?));
    let (failure, read) = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        tokio::join!(interrupted, during)
    })
    .await?;
    read?;
    let e = failure.err().ok_or("unexpected success")?;
    assert_eq!(
        (e.status, e.code.as_str(), e.detail.as_str()),
        (
            500,
            "aifina.infra.sqlite_write_failed",
            "Internal server error"
        )
    );
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let held = inspect(&dir, |db| {
        let counts:(i64,i64)=db.query_row("SELECT (SELECT count(*) FROM pty_due_diligence_check),(SELECT count(*) FROM local_cmd_receipt WHERE command_type='party.diligence.refresh')",[],|r|Ok((r.get(0)?,r.get(1)?)))?;
        assert_eq!(counts, (0, 0));
        db.execute_batch("DROP TRIGGER interrupt_receipt")?;
        Ok(CustodyBlobRef(db.query_row("SELECT json_extract(new_json,'$.decision.dossier_ref') FROM sys_audit_record WHERE action='diligence.sealed' AND org_id=?1",[org.as_str()],|r|r.get(0))?))
    })?;
    let path = Path::new(&dir);
    let keys = ThreeSlotKeystoreFile::read_from_file(&path.join("standalone.aifina.keystore"))?
        .unlock_with_master_password(PASSWORD.as_bytes())?;
    let vault = LocalVaultCasAdapter::new(path.join("cas_vault"), keys.dmk_zeroizing())?;
    let verify = async || -> TestResult {
        let pdf = vault.get_blob_stream(&org, &held, None, None).await?;
        assert!(pdf.starts_with(b"%PDF-"));
        assert_eq!(
            held.0,
            format!("vault://sha256/{}", hex::encode(Sha256::digest(pdf)))
        );
        let e = vault
            .delete_blob(&org, &held)
            .await
            .err()
            .ok_or("unexpected success")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (423, "axioma.archive.legal_hold_locked")
        );
        let e = vault
            .get_blob_stream(&foreign, &held, None, None)
            .await
            .err()
            .ok_or("unexpected success")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (404, "axioma.archive.blob_not_found")
        );
        Ok(())
    };
    verify().await?;
    let core = reopen().await?;
    let forged = envelope(
        &foreign,
        Call::new(IMPORT, "foreign", json!({"dossier_ref":held.0})),
    )?;
    let e = dispatch_command(&core, forged)
        .await
        .err()
        .ok_or("unexpected success")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (403, "aifina.auth.org_mismatch")
    );
    let mut changed = refresh()?;
    let mut payload: Value = serde_json::from_str(&changed.payload_jcs)?;
    payload["amount"]["minor"] = json!("44");
    changed.payload_jcs = canonicalize_jcs_string(&payload)?;
    let e = with_local_egress_port(gateway.clone(), dispatch_command(&core, changed))
        .await
        .err()
        .ok_or("unexpected success")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );
    let success =
        with_local_egress_port(gateway.clone(), dispatch_command(&core, refresh()?)).await?;
    assert!(!success.idempotency_replayed);
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let core = reopen().await?;
    let replay =
        with_local_egress_port(gateway.clone(), dispatch_command(&core, refresh()?)).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, success.cmd_receipt_id);
    assert_eq!(gateway.calls.load(Ordering::Relaxed), 1);
    verify().await?;
    let result: Value = serde_json::from_str(&query_metadata(&core, CHECK.into(), filters).await?)?;
    assert_eq!(
        result,
        json!({"partyId":party,"checkedOn":"2026-03-15","checkId":success.aggregate_id,"score":100,"disposition":"Green","dossierRef":held.0})
    );
    for (date, quote) in [("2026-02-28", "Clause 17"), ("2026-03-01", "Clause 23")] {
        let result: Value =
            callbacks!(query, core)(SEARCH, json!({"query":"Clause","economic_date":date})).await?;
        assert_eq!(result["cards"][0]["quote"], quote);
    }
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    inspect(&dir, |db| {
        assert_eq!(catalog(db)?, fresh);
        evidence(db)?;
        let rows:i64=db.query_row("SELECT count(*) FROM pty_due_diligence_check WHERE dossier_ref=?1 AND org_id=?2 AND score=100 AND disposition='Green'",[held.0.as_str(),org.as_str()],|r|r.get(0))?;
        assert_eq!(rows, 1);
        assert_eq!(db.query_row("SELECT count(*) FROM sys_outbox WHERE topic IN ('legal.sources.import','party.diligence.refresh') OR payload_jcs LIKE '%archive_base64%' OR payload_jcs LIKE '%dossier_ref%'",[],|r|r.get::<_,i64>(0))?,0);
        let err=db.execute("INSERT INTO pty_due_diligence_check SELECT 'chk_01J00000000000000000000099',?1,party_id,'missing','digest',checked_on,fresh_through,disposition,score,deal_jcs,dossier_ref FROM pty_due_diligence_check",[foreign.as_str()]).err().ok_or("unexpected success")?;
        assert_eq!(err.sqlite_error().map(|e| e.extended_code), Some(787));
        Ok(())
    })
}
