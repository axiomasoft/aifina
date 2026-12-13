//! Production command, semantic and encrypted lifecycle boundaries.
#![forbid(unsafe_code)]
#[expect(dead_code, unused_macros, reason = "Fixed owner and native receipts")]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantCtx, TenantId, canonicalize_jcs_bytes};
use aifina_ports::{QueryRequest, SemanticQuery};
use aifina_store_sqlite::{
    adapters::{self, journal},
    rusqlite::Connection,
    standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection},
};
use aifina_testkit::{
    document_scenario::Call,
    journal_compaction_scenario::{Check, Issued, LEGACY, OWNER, replay},
    journal_history,
    report_delivery_scenario::denied,
    report_drilldown_scenario::*,
};
use journal_host::{envelope, initialize_for};

fn integrity(db: &Connection) -> Check<Vec<String>> {
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    let keys=db.prepare("SELECT t.name||':'||f.[table]||':'||group_concat(f.[from]||'='||f.[to],',' ORDER BY f.seq)
      FROM sqlite_schema t,pragma_foreign_key_list(t.name) f
      WHERE t.type='table' AND t.name LIKE 'fin_journal_%'
      GROUP BY t.name,f.id ORDER BY 1")?.query_map([],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
    for side in ["debit", "credit"] {
        assert!(keys.contains(&format!("fin_journal_corr_pair:fin_journal_line:org_id=org_id,entry_id=entry_id,{side}_line_no=line_no")));
    }
    Ok(keys)
}

#[test]
fn legacy_journal_keeps_report_membership() -> Check {
    let dir = tempfile::tempdir()?;
    let key = zeroize::Zeroizing::new([12; 32]);
    let open = |name: &str| {
        open_hardened_connection(
            &dir.path().join(name),
            &key,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
    };
    let (fresh, _lock) = open("fresh.db")?;
    fresh.execute_batch("BEGIN IMMEDIATE")?;
    adapters::apply_data_plane_migrations(&fresh)?;
    fresh.execute_batch("COMMIT")?;
    let expected = integrity(&fresh)?;
    {
        let (db, _lock) = open("old.db")?;
        db.execute_batch(&journal_history::predecessor_schema(false)?)?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        adapters::coa::apply_coa_dimensions_migration(&db)?;
        db.execute_batch(&journal_history::history(false))?;
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,1,'Company','ZZ','USD','LEGAL_ENTITY',7,'ACTIVE','{}')",[LEGACY])?;
        db.execute_batch("COMMIT")?;
    }
    let mut previous = None;
    for pass in 0..2 {
        let (db, _lock) = open("old.db")?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        if pass == 0 {
            journal::apply_journal_migration(&db)?;
            adapters::settlement::apply_settlement_migration(&db)?;
            db.execute_batch("ALTER TABLE tax_period_lock RENAME TO archived_filing_locks")?;
            adapters::tax::migrate(&db)?;
        }
        adapters::apply_data_plane_migrations(&db)?;
        db.execute_batch("COMMIT")?;
        assert_eq!(integrity(&db)?, expected);
        assert_eq!(
            db.query_row(journal_history::RECOVERED, [], |r| r.get::<_, i64>(0))?,
            1
        );
        use aifina_testkit::journal_compaction_scenario::{
            DELTAS, DIRECT, Fact, HISTORY, recovered,
        };
        let facts = |sql: &str| -> Check<Vec<Fact>> {
            Ok(db
                .prepare(sql)?
                .query_map([LEGACY], |r| r.try_into())?
                .collect::<Result<_, _>>()?)
        };
        let hash = recovered(
            db.query_row(HISTORY, [LEGACY], |r| r.try_into())?,
            &facts(DIRECT)?,
            &facts(DELTAS)?,
        )?;
        if let Some(old) = previous.replace(hash.to_owned()) {
            assert_eq!(old, hash);
        }
    }
    Ok(())
}

type Core = flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>;
async fn send(core: &Core, org: &OrgId, call: Call) -> Check<Issued> {
    let r = dispatch_command(core, envelope(org, call)?).await?;
    Ok((r.aggregate_id, r.cmd_receipt_id, r.idempotency_replayed))
}
async fn reopen(core: Core, dir: &str, seal: &str) -> Check<Core> {
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    Ok(open_local_core(
        dir.into(),
        OWNER.into(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal.into(),
    )
    .await?)
}

#[tokio::test]
async fn encrypted_reports() -> Check {
    const CHILD: &str = "AIFINA_DRILLDOWN_RESTART";
    if let Some(file) = std::env::var_os(CHILD) {
        let (dir, seal, c, d): (String, String, TenantCtx, QueryRequest) =
            serde_json::from_slice(&std::fs::read(file)?)?;
        let core = open_local_core(
            dir,
            OWNER.into(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
            seal,
        )
        .await?;
        let (_, _, q, _) = core.settlement_ports();
        denied(&q, &c, d).await?;
        let fresh = cash(&q, &c, 610).await?;
        let v = q.execute(&c, fresh).await?;
        assert_eq!(v.data["rows"].as_array().ok_or("cash")?.len(), 5);
        reconcile(&q, &c, 610).await?;
        drop(q);
        shutdown_graceful(&core, 5000).await?;
        return Ok(());
    }
    let (root, dir, seal, org, init) = initialize_for(OrgId::parse(OWNER)?).await?;
    let core = init.core;
    let (peers, serial) = {
        let (host, _, q, ctx) = core.settlement_ports();
        let mut c = ctx?;
        c.read_sensitive = false;
        let peers = [
            TenantCtx {
                org_id: OrgId::generate(),
                ..c.clone()
            },
            TenantCtx {
                org_id: OrgId::generate(),
                tenant_id: TenantId::generate(),
                ..c.clone()
            },
        ];
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        for p in [&c, &peers[0], &peers[1]] {
            db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[p.org_id.as_str(),p.tenant_id.as_str()])?;
            db.execute_batch(&setup(&p.org_id)?)?;
        }
        for p in &peers {
            let call = peer_post();
            journal::dispatch(
                db,
                p,
                call.key,
                &call.body,
                &call.idempotency,
                1_780_000_000_000,
            )?
            .ok_or("peer post")?;
        }
        tx.commit()?;
        for p in &peers {
            let control = q.execute(p, quarter("osv", None)).await?;
            assert_eq!(control.data["pinnedWatermark"], "1");
            let err = dispatch_command(&core, envelope(&p.org_id, collection())?)
                .await
                .err()
                .ok_or("foreign write")?;
            assert_eq!(
                (err.status, err.code.as_str()),
                (403, "aifina.auth.org_mismatch")
            );
        }
        let dispatch = async |call| send(&core, &org, call).await;
        management(&q, &c, dispatch).await?;
        populate(dispatch).await?;
        let serial = reconcile(&q, &c, 609).await?;
        let tx = host.begin_immediate_write().await?;
        let call = collection();
        journal::dispatch(
            tx.conn()?,
            &c,
            call.key,
            &call.body,
            &call.idempotency,
            1_780_000_000_000,
        )?
        .ok_or("collection")?;
        assert_eq!(
            tx.conn()?.query_row(
                "SELECT committed_seq FROM fin_journal_sequence WHERE org_id=?1",
                [OWNER],
                |r| r.get::<_, i64>(0)
            )?,
            610
        );
        pinned(&q, &c, &cash(&q, &c, 609).await?).await?;
        drop(tx);
        (peers, serial)
    };
    let core = reopen(core, &dir, &seal).await?;
    let (first, c, d) = {
        let (host, _, q, ctx) = core.settlement_ports();
        let mut c = ctx?;
        c.read_sensitive = false;
        let d = cash(&q, &c, 609).await?;
        permissions(&q, &c, &peers, &d).await?;
        let gate = tokio::sync::Barrier::new(2);
        let write = async || {
            gate.wait().await;
            send(&core, &org, collection()).await
        };
        let (first, read) = tokio::join!(write(), async {
            gate.wait().await;
            reconcile(&q, &c, 609).await
        });
        assert_eq!(serial, read?);
        pinned(&q, &c, &d).await?;
        assert_eq!(serial, reconcile(&q, &c, 609).await?);
        let tx = host.begin_immediate_write().await?;
        integrity(tx.conn()?)?;
        (first?, c, d)
    };
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let file = root.path().join("input.json");
    std::fs::write(&file, canonicalize_jcs_bytes(&(&dir, &seal, &c, &d))?)?;
    assert!(
        std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "encrypted_reports", "--nocapture"])
            .env(CHILD, file)
            .status()?
            .success()
    );
    let core = open_local_core(
        dir,
        OWNER.into(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal,
    )
    .await?;
    replay(&first, send(&core, &org, collection()).await?);
    let (host, _, q, _) = core.settlement_ports();
    reconcile(&q, &c, 610).await?;
    contours(&q, &c, async |call| send(&core, &org, call).await).await?;
    capital(&q, &c, async |call| send(&core, &org, call).await).await?;
    let tx = host.begin_immediate_write().await?;
    integrity(tx.conn()?)?;
    drop(tx);
    drop(q);
    shutdown_graceful(&core, 5000).await?;
    Ok(())
}
