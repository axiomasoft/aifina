//! Sealed journal tails on a live encrypted native file.
#![forbid(unsafe_code)]
#[expect(
    dead_code,
    unused_macros,
    reason = "Fixed owner and complete native receipts for replay"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantCtx, TenantId};
use aifina_store_sqlite::{
    adapters::{
        self,
        journal::{self, analytics},
    },
    rusqlite::Connection,
    standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection},
};
use aifina_testkit::{
    document_scenario::Call,
    journal_compaction_scenario::*,
    journal_fixture::{
        CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
    },
    journal_history,
};
use journal_host::{envelope, initialize_for};

type Core = flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>;

fn facts(db: &Connection, sql: &str, org: &str) -> Check<Vec<Fact>> {
    Ok(db
        .prepare(sql)?
        .query_map([org], |r| r.try_into())?
        .collect::<Result<_, _>>()?)
}
fn counts(db: &Connection, org: &str) -> Check<(i64, i64, i64, i64)> {
    Ok(db.query_row(COUNTS, [org], |r| r.try_into())?)
}
fn scan(db: &Connection, n: i64, covered: usize) -> Check<Scan> {
    reconcile(
        n,
        covered,
        facts(db, DIRECT, OWNER)?,
        facts(db, DELTAS, OWNER)?,
        facts(db, BUCKETS, OWNER)?,
        facts(db, PAIRS, OWNER)?,
    )
}

fn integrity(db: &Connection) -> Check<Vec<String>> {
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    let keys:Vec<String>=db.prepare("SELECT t.name||':'||f.[table]||':'||group_concat(f.[from]||'='||f.[to],',' ORDER BY f.seq)
      FROM sqlite_schema t,pragma_foreign_key_list(t.name) f
      WHERE t.type='table' AND (t.name LIKE 'fin_journal_%' OR t.name IN ('rpt_bucket_delta','rpt_turnover_bucket'))
      GROUP BY t.name,f.id ORDER BY 1")?.query_map([],|r|r.get(0))?.collect::<Result<_,_>>()?;
    for side in ["debit", "credit"] {
        assert!(keys.contains(&format!("fin_journal_corr_pair:fin_journal_line:org_id=org_id,entry_id=entry_id,{side}_line_no=line_no")));
    }
    Ok(keys)
}

#[test]
fn encrypted_populated_upgrade() -> Check {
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
    let clean = integrity(&fresh)?;
    let assert_fenced = |db: &Connection| -> Check {
        let err = journal::apply_journal_migration(db)
            .err()
            .ok_or("backfilled fenced history")?;
        let expected =
            format!("AXIOMA_PLACEMENT_FENCED: org {LEGACY} write_fence_state is MOVED_READ_ONLY");
        assert!(err.to_string().contains(&expected), "{err}");
        Ok(())
    };
    {
        let (db, _lock) = open("history.db")?;
        db.execute_batch(&journal_history::predecessor_schema(false)?)?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        adapters::coa::apply_coa_dimensions_migration(&db)?;
        db.execute_batch(&journal_history::history(false))?;
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,1,'Company','ZZ','USD','LEGAL_ENTITY',7,'MOVED_READ_ONLY','{}')",[LEGACY])?;
        db.execute_batch("COMMIT")?;

        db.execute_batch("BEGIN IMMEDIATE")?;
        assert_fenced(&db)?;
        db.execute_batch("ROLLBACK")?;
        assert!(!db.table_exists(None, "rpt_bucket_delta")?);
        assert!(
            !db.prepare(
                "SELECT 1 FROM pragma_table_info('fin_journal_entry') WHERE name='posting_group_id'"
            )?
            .exists([])?
        );
        let old: (String, i64) = db.query_row(
            "SELECT payload,sequence FROM fin_posting_group WHERE org_id=?1 AND id=?2",
            [LEGACY, journal_history::GROUP],
            |r| r.try_into(),
        )?;
        assert_eq!(old, ("{}".to_owned(), 37));
        db.execute(
            "UPDATE core_organization SET write_fence_state='ACTIVE' WHERE id=?1",
            [LEGACY],
        )?;
    }
    let mut before = None;
    for _ in 0..2 {
        let (db, _lock) = open("history.db")?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        // The metadata baseline indexes posting_group_id. Restore the pre-journal
        // catalog first and archive the fixture's legacy filing projection.
        if before.is_none() {
            journal::apply_journal_migration(&db)?;
            adapters::settlement::apply_settlement_migration(&db)?;
            db.execute_batch("ALTER TABLE tax_period_lock RENAME TO archived_filing_locks")?;
            adapters::tax::migrate(&db)?;
        }
        adapters::apply_data_plane_migrations(&db)?;
        db.execute_batch("COMMIT")?;
        assert_eq!(integrity(&db)?, clean);
        assert_eq!(
            db.query_row(journal_history::RECOVERED, [], |r| r.get::<_, i64>(0))?,
            1
        );
        let hash = recovered(
            db.query_row(HISTORY, [LEGACY], |r| r.try_into())?,
            &facts(&db, DIRECT, LEGACY)?,
            &facts(&db, DELTAS, LEGACY)?,
        )?;
        if let Some(first) = before.replace(hash.to_owned()) {
            assert_eq!(first, hash);
        }
    }
    let (mut db, _lock) = open("history.db")?;
    let tx = db
        .transaction_with_behavior(aifina_store_sqlite::rusqlite::TransactionBehavior::Immediate)?;
    analytics::compact_placed(&tx, LEGACY, 7)?;
    assert_eq!(counts(&tx, LEGACY)?, (37, 2, 2, 1));
    drop(tx);
    let tx = db
        .transaction_with_behavior(aifina_store_sqlite::rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(
        "UPDATE core_organization SET write_fence_state='MOVED_READ_ONLY' WHERE id=?1",
        [LEGACY],
    )?;
    let err = analytics::compact_placed(&tx, LEGACY, 7)
        .err()
        .ok_or("compacted fenced placement")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.routing.placement_fenced")
    );
    assert_eq!(counts(&tx, LEGACY)?, (37, 2, 2, 0));
    // A complete journal needs no writes. Missing deltas alone require admission.
    journal::apply_journal_migration(&tx)?;
    tx.execute_batch("DROP TABLE rpt_bucket_delta")?;
    assert_fenced(&tx)?;
    tx.rollback()?;
    Ok(())
}

async fn send(core: &Core, org: &OrgId, call: Call) -> Check<Issued> {
    let r = dispatch_command(core, envelope(org, call)?).await?;
    Ok((r.aggregate_id, r.cmd_receipt_id, r.idempotency_replayed))
}
async fn restart(core: Core, dir: &str, seal: &str) -> Check<Core> {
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

async fn seed(core: &Core) -> Check<[TenantCtx; 2]> {
    let (host, _, _, ctx) = core.settlement_ports();
    let owner = ctx?;
    let peers = [
        TenantCtx {
            org_id: OrgId::generate(),
            ..owner.clone()
        },
        TenantCtx {
            org_id: OrgId::generate(),
            tenant_id: TenantId::generate(),
            ..owner.clone()
        },
    ];
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    for p in std::iter::once(&owner).chain(&peers) {
        let org = p.org_id.as_str();
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[org,p.tenant_id.as_str()])?;
        db.execute_batch(&cash_and_receivable_accounts(org, "USD"))?;
    }
    for p in &peers {
        let org = p.org_id.as_str();
        let id = aifina_core::JournalEntryId::generate();
        let mut f = JournalFixture::new(
            org,
            p.actor_id.as_str(),
            id.as_str(),
            "2026-03-06",
            CASH_VERSION,
            RECEIVABLE_VERSION,
        );
        f.currency = "USD";
        f.amount = 11;
        db.execute_batch(&f.sql()?.complete())?;
    }
    tx.commit()?;
    Ok(peers)
}

async fn isolated(core: &Core, peers: &[TenantCtx], n: i64) -> Check {
    let (host, _, q, c) = core.settlement_ports();
    let c = c?;
    for peer in peers {
        current(&q, peer, 1).await?;
        current(&q, &c, n).await?;
        let bad = dispatch_command(core, envelope(&peer.org_id, post(301))?)
            .await
            .err()
            .ok_or("accepted foreign envelope")?;
        assert_eq!(
            (bad.status, bad.code.as_str(), bad.r#type.as_str()),
            (
                403,
                "aifina.auth.org_mismatch",
                "urn:aifina:problem:auth:org_mismatch"
            )
        );
        let tx = host.begin_immediate_write().await?;
        assert_eq!(counts(tx.conn()?, peer.org_id.as_str())?, (1, 2, 2, 0));
        assert_eq!(counts(tx.conn()?, OWNER)?.0, n);
    }
    Ok(())
}

// Keep timer-driven maintenance on the bootstrap runtime. This test drives the
// very same compactor explicitly, even on disks where 300 durable writes take
// longer than the background interval.
fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}
#[test]
fn serialized_writer_and_lost_ack() -> Check {
    let run = runtime()?;
    let (_root, dir, seal, org, init) =
        runtime()?.block_on(initialize_for(OrgId::parse(OWNER)?))?;
    let core = init.core;
    let peers = run.block_on(seed(&core))?;
    let (cursor, prefix) = run.block_on(async {
        let (host, _, q, c) = core.settlement_ports();
        let mut c = c?;
        c.read_sensitive = false;
        current(&q, &c, 0).await?;
        stream(1..=99, async |call| send(&core, &org, call).await).await?;
        current(&q, &c, 99).await?;
        let cursor = pin(&q, &c).await?;
        let tx = host.begin_immediate_write().await?;
        let prefix = scan(tx.conn()?, 99, 0)?;
        let call = post(100);
        assert!(
            journal::dispatch(
                tx.conn()?,
                &c,
                call.key,
                &call.body,
                &call.idempotency,
                1_780_000_000_000
            )?
            .is_some()
        );
        assert_eq!(counts(tx.conn()?, OWNER)?, (100, 400, 400, 0));
        assert_eq!(analytics::compact(&tx, &org)?, 200);
        assert_eq!(counts(tx.conn()?, OWNER)?, (100, 400, 400, 200));
        current(&q, &c, 99).await?;
        resume(&q, &c, &cursor).await?;
        drop(tx);
        Ok::<_, Box<dyn std::error::Error>>((cursor, prefix))
    })?;
    let core = runtime()?.block_on(restart(core, &dir, &seal))?;
    let (end, final_scan, final_page) = run.block_on(async {
        let (host, _, q, c) = core.settlement_ports();
        let mut c = c?;
        c.read_sensitive = false;
        let tx = host.begin_immediate_write().await?;
        assert_eq!(counts(tx.conn()?, OWNER)?, (99, 396, 396, 0));
        assert_eq!(prefix, scan(tx.conn()?, 99, 0)?);
        assert_eq!(analytics::compact(&tx, &org)?, 198);
        let barrier = tokio::sync::Barrier::new(2);
        let (writer, publish) = tokio::join!(
            async {
                barrier.wait().await;
                send(&core, &org, post(100)).await
            },
            async {
                barrier.wait().await;
                current(&q, &c, 99).await?;
                resume(&q, &c, &cursor).await?;
                tx.commit()?;
                Ok::<_, Box<dyn std::error::Error>>(())
            }
        );
        publish?;
        assert!(!writer?.2);
        current(&q, &c, 100).await?;
        stream(101..=101, async |call| send(&core, &org, call).await).await?;
        current(&q, &c, 101).await?;
        resume(&q, &c, &cursor).await?;
        let end = stream(102..=300, async |call| send(&core, &org, call).await).await?;
        isolated(&core, &peers, 300).await?;
        let final_page = current(&q, &c, 300).await?;
        let tx = host.begin_immediate_write().await?;
        let final_scan = scan(tx.conn()?, 300, 198)?;
        assert_eq!(analytics::compact(&tx, &org)?, 256);
        current(&q, &c, 300).await?;
        assert_eq!(scan(tx.conn()?, 300, 454)?, final_scan);
        integrity(tx.conn()?)?;
        tx.commit()?;
        Ok::<_, Box<dyn std::error::Error>>((end, final_scan, final_page))
    })?;
    let core = runtime()?.block_on(restart(core, &dir, &seal))?;
    run.block_on(async {
        let (host, _, q, c) = core.settlement_ports();
        let c = c?;
        replay(&end, send(&core, &org, post(300)).await?);
        for (old, add) in [(454, 146), (600, 0)] {
            let tx = host.begin_immediate_write().await?;
            assert_eq!(scan(tx.conn()?, 300, old)?, final_scan);
            assert_eq!(analytics::compact(&tx, &org)?, add);
            tx.commit()?;
            resume(&q, &c, &cursor).await?;
            assert_eq!(current(&q, &c, 300).await?, final_page);
        }
        let tx = host.begin_immediate_write().await?;
        assert_eq!(scan(tx.conn()?, 300, 600)?, final_scan);
        integrity(tx.conn()?)?;
        drop(tx);
        invalid(&q, &c).await?;
        final_scan.prefixes(&q, &c).await?;
        isolated(&core, &peers, 300).await
    })?;
    run.block_on(shutdown_graceful(&core, 5000))?;
    drop(core);
    let (_serial_root, _, _, org, serial) =
        runtime()?.block_on(initialize_for(OrgId::parse(OWNER)?))?;
    let control = serial.core;
    run.block_on(async {
        seed(&control).await?;
        stream(1..=300, async |call| send(&control, &org, call).await).await?;
        {
            let (host, _, q, c) = control.settlement_ports();
            let tx = host.begin_immediate_write().await?;
            scan(tx.conn()?, 300, 0)?;
            drop(tx);
            assert_eq!(current(&q, &c?, 300).await?, final_page);
        }
        shutdown_graceful(&control, 5000).await?;
        Ok(())
    })
}
