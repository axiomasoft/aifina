//! Pre-stripe upgrades, interrupted publication and scoped snapshots on encrypted files.
#![forbid(unsafe_code)]
#[expect(
    dead_code,
    unused_macros,
    reason = "Use fixed owner and full native receipts"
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
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::{
    document_scenario::Call, journal_compaction_scenario::*,
    journal_fixture::cash_and_receivable_accounts, rollup_snapshot_scenario as snapshot,
};
use journal_host::{envelope, initialize_for};
type Core = flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>;

fn catalog(db: &Connection) -> Check<Vec<String>> {
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    let keys=db.prepare("WITH t AS (SELECT name FROM sqlite_schema WHERE type='table' AND
        (name LIKE 'rpt_rollup_%' OR name IN ('rpt_bucket_delta','rpt_turnover_bucket','fin_journal_corr_pair')))
        SELECT t.name||':'||f.[table]||':'||group_concat(f.[from]||'='||f.[to],',' ORDER BY f.seq)
          FROM t,pragma_foreign_key_list(t.name) f GROUP BY t.name,f.id
        UNION ALL SELECT t.name||':'||c.cid||':'||c.name||':'||c.type||':'||c.pk||':'||c.[notnull]||':'||coalesce(c.dflt_value,'')
          FROM t,pragma_table_info(t.name) c
        UNION ALL SELECT t.name||':'||i.name||':'||i.[unique]||':'||x.seqno||':'||x.name
          FROM t,pragma_index_list(t.name) i,pragma_index_info(i.name) x
        ORDER BY 1")?.query_map([],|r|r.get(0))?.collect::<Result<Vec<String>,_>>()?;
    for side in ["debit", "credit"] {
        assert!(keys.contains(&format!("fin_journal_corr_pair:fin_journal_line:org_id=org_id,entry_id=entry_id,{side}_line_no=line_no")));
    }
    Ok(keys)
}

fn witness(db: &Connection, upgraded: bool) -> Check<Vec<snapshot::Legacy>> {
    let mut all = vec![];
    for &(table, _) in &snapshot::TABLES[..3] {
        let rows = db
            .prepare(&snapshot::history_sql(table, upgraded))?
            .query_map([OWNER], |r| r.try_into())?
            .collect::<Result<Vec<_>, _>>()?;
        snapshot::history(table, &rows)?;
        all.extend(rows);
    }
    Ok(all)
}

#[tokio::test]
async fn populated_unstriped_projections_survive_two_upgrades() -> Check {
    let tmp = tempfile::tempdir()?;
    let key = zeroize::Zeroizing::new([12; 32]);
    let open = |name: &str| {
        SqliteLifecycleHost::open(
            tmp.path().join(name),
            &key,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            1,
        )
    };
    let (_root, _, _, _, init) = initialize_for(OrgId::parse(OWNER)?).await?;
    let (_, _, q, c) = init.core.settlement_ports();
    let mut c = c?;
    c.read_sensitive = false;
    let tx = init
        .core
        .settlement_ports()
        .0
        .begin_immediate_write()
        .await?;
    register(tx.conn()?, &c)?;
    tx.conn()?.execute_batch(&snapshot::seed(OWNER)?)?;
    tx.commit()?;
    let clean_page = current(&q, &c, 1).await?;
    drop(q);
    shutdown_graceful(&init.core, 5000).await?;
    let clean = open("clean.db")?;
    let tx = clean.begin_immediate_write().await?;
    adapters::apply_data_plane_migrations(tx.conn()?)?;
    let expected = catalog(tx.conn()?)?;
    tx.commit()?;
    let old = {
        let host = open("old.db")?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute_batch(&snapshot::predecessor(false)?)?;
        db.execute_batch(&snapshot::seed(OWNER)?)?;
        let group: String = db.query_row(
            "SELECT posting_group_id FROM fin_journal_entry WHERE org_id=?1",
            [OWNER],
            |r| r.get(0),
        )?;
        for sql in [
            include_str!(
                "../../aifina-store-sqlite/sql/universal_journal/queries/project_account_day.sql"
            ),
            include_str!(
                "../../aifina-store-sqlite/sql/universal_journal/queries/project_analytic_month.sql"
            ),
            include_str!(
                "../../aifina-store-sqlite/sql/universal_journal/queries/project_corr_month.sql"
            ),
        ] {
            db.execute(sql, [OWNER, &group])?;
        }
        let before = witness(db, false)?;
        tx.commit()?;
        before
    };
    for pass in 0..2 {
        let host = open("old.db")?;
        let tx = host.begin_immediate_write().await?;
        // Add the column before the baseline creates its stripe indexes.
        journal::apply_journal_migration(tx.conn()?)?;
        adapters::apply_data_plane_migrations(tx.conn()?)?;
        if pass == 0 {
            register(tx.conn()?, &c)?;
        }
        tx.commit()?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        assert_eq!(catalog(db)?, expected);
        assert_eq!(witness(db, true)?, old);
        assert_eq!(db.query_row("SELECT count(*) FROM rpt_bucket_delta WHERE org_id=?1 AND stripe=1 AND committed_seq=1",[OWNER],|r|r.get::<_,i64>(0))?,2);
        tx.commit()?;
        let page = analytics::read(&host, &c, request()).await?;
        assert_eq!(aifina_core::canonicalize_jcs_bytes(&page.data)?, clean_page);
        for (stripe, seq, valid) in snapshot::PROBES {
            let tx = host.begin_immediate_write().await?;
            let result = tx
                .conn()?
                .execute(snapshot::STRIPE_PROBE, (OWNER, stripe, seq));
            if valid {
                assert_eq!(result?, 1);
            } else {
                let e = result.err().ok_or("accepted an invalid delta")?;
                assert_eq!(
                    e.sqlite_error().map(|code| code.extended_code),
                    Some(275),
                    "{e}"
                );
            }
            drop(tx);
        }
    }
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
fn counts(db: &Connection, org: &str) -> Check<(i64, i64, i64, i64)> {
    Ok(db.query_row(COUNTS, [org], |r| r.try_into())?)
}
async fn physical(core: &Core, n: i64, covered: i64) -> Check {
    let tx = core.settlement_ports().0.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(counts(db, OWNER)?, (n, n * 4, n * 4, covered * 2));
    for (table, mult) in snapshot::TABLES {
        let rows=db.prepare(&format!("SELECT committed_seq,stripe,count(*) FROM {table} WHERE org_id=?1 GROUP BY committed_seq,stripe ORDER BY committed_seq"))?
            .query_map([OWNER],|r|r.try_into())?.collect::<Result<Vec<_>,_>>()?;
        snapshot::stripes(
            &rows,
            if table == "rpt_turnover_bucket" {
                covered
            } else {
                n
            },
            mult,
        );
    }
    if n == 50 {
        let facts = |sql: &str| -> Check<Vec<Fact>> {
            Ok(db
                .prepare(sql)?
                .query_map([OWNER], |r| r.try_into())?
                .collect::<Result<_, _>>()?)
        };
        let scan = reconcile(
            50,
            usize::try_from(covered * 2)?,
            facts(DIRECT)?,
            facts(DELTAS)?,
            facts(BUCKETS)?,
            facts(PAIRS)?,
        )?;
        tx.commit()?;
        let (_, _, q, c) = core.settlement_ports();
        scan.prefixes(&q, &c?).await?;
    } else {
        catalog(db)?;
        tx.commit()?;
    }
    Ok(())
}
fn register(db: &Connection, p: &TenantCtx) -> Check {
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[p.org_id.as_str(),p.tenant_id.as_str()])?;
    Ok(())
}

async fn peers(core: &Core, owner: &TenantCtx) -> Check<[TenantCtx; 2]> {
    let others = [
        TenantCtx {
            org_id: OrgId::from_parts(0, 0, 2),
            ..owner.clone()
        },
        TenantCtx {
            org_id: OrgId::from_parts(0, 0, 3),
            tenant_id: TenantId::generate(),
            ..owner.clone()
        },
    ];
    let tx = core.settlement_ports().0.begin_immediate_write().await?;
    register(tx.conn()?, owner)?;
    for p in &others {
        register(tx.conn()?, p)?;
        tx.conn()?
            .execute_batch(&snapshot::seed(p.org_id.as_str())?)?;
    }
    tx.commit()?;
    Ok(others)
}
async fn compare(core: &Core, peers: &[TenantCtx], entry: &str, cursor: &str) -> Check<Vec<u8>> {
    let (host, _, q, c) = core.settlement_ports();
    let mut c = c?;
    c.read_sensitive = true;
    c.visible_direction_ids = "*".into();
    for peer in peers {
        snapshot::isolation(&q, &c, peer, entry).await?;
        let bad = dispatch_command(core, envelope(&peer.org_id, post(59))?)
            .await
            .err()
            .ok_or("foreign envelope")?;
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
        tx.commit()?;
    }
    snapshot::visibility(&q, &c, cursor).await
}

async fn exercise(core: Core, dir: &str, seal: &str, race: bool) -> Check<Vec<u8>> {
    let org = OrgId::parse(OWNER)?;
    let (cursor, original, others) = {
        let (host, _, q, c) = core.settlement_ports();
        let mut c = c?;
        c.read_sensitive = false;
        let others = peers(&core, &c).await?;
        let tx = host.begin_immediate_write().await?;
        tx.conn()?
            .execute_batch(&cash_and_receivable_accounts(OWNER, "USD"))?;
        tx.commit()?;
        let (cursor, original) =
            snapshot::prefix(&q, &c, async |call| send(&core, &org, call).await).await?;
        if race {
            let tx = host.begin_immediate_write().await?;
            let call = snapshot::reversal(&original.0);
            journal::dispatch(
                tx.conn()?,
                &c,
                call.key,
                &call.body,
                &call.idempotency,
                1_780_000_000_000,
            )?
            .ok_or("not handled")?;
            assert_eq!(analytics::compact(&tx, &org)?, 100);
            assert_eq!(counts(tx.conn()?, OWNER)?, (50, 200, 200, 100));
            current(&q, &c, 49).await?;
            drop(tx);
        }
        (cursor, original, others)
    };
    let core = if race {
        restart(core, dir, seal).await?
    } else {
        core
    };
    let (retry, issued, before) = {
        let (host, _, q, c) = core.settlement_ports();
        let mut c = c?;
        c.read_sensitive = false;
        current(&q, &c, 49).await?;
        let tx = host.begin_immediate_write().await?;
        assert_eq!(counts(tx.conn()?, OWNER)?, (49, 196, 196, 0));
        assert_eq!(analytics::compact(&tx, &org)?, 98);
        let write = send(&core, &org, snapshot::reversal(&original.0));
        if race {
            let barrier = tokio::sync::Barrier::new(2);
            let (posted, published) = tokio::join!(
                async {
                    barrier.wait().await;
                    write.await
                },
                async {
                    barrier.wait().await;
                    current(&q, &c, 49).await?;
                    tx.commit()?;
                    Ok::<_, Box<dyn std::error::Error>>(())
                }
            );
            published?;
            assert!(!posted?.2);
        } else {
            tx.commit()?;
            assert!(!write.await?.2);
        }
        current(&q, &c, 50).await?;
        physical(&core, 50, 49).await?;
        let (retry, issued) =
            snapshot::classified(async |call| send(&core, &org, call).await).await?;
        let before = compare(&core, &others, &issued.0, &cursor).await?;
        let tx = host.begin_immediate_write().await?;
        assert_eq!(analytics::compact(&tx, &org)?, 10);
        tx.commit()?;
        snapshot::close(async |call| send(&core, &org, call).await).await?;
        let tx = host.begin_immediate_write().await?;
        adapters::apply_data_plane_migrations(tx.conn()?)?;
        tx.commit()?;
        (retry, issued, before)
    };
    let core = restart(core, dir, seal).await?;
    replay(&issued, send(&core, &org, retry).await?);
    let bad = dispatch_command(&core, envelope(&org, post(59))?)
        .await
        .err()
        .ok_or("period open")?;
    assert_eq!(
        (bad.status, bad.code.as_str(), bad.r#type.as_str()),
        (
            409,
            "aifina.ledger.period_closed",
            "urn:aifina:problem:ledger:period-closed"
        )
    );
    assert_eq!(before, compare(&core, &others, &issued.0, &cursor).await?);
    physical(&core, 54, 54).await?;
    shutdown_graceful(&core, 5000).await?;
    Ok(before)
}

#[test]
fn encrypted_serial_and_interrupted_snapshots() -> Check {
    // Keep scheduled compaction off the manual publication runtime.
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
    };
    let run = |race| -> Check<Vec<u8>> {
        let (_root, dir, seal, _, init) =
            runtime()?.block_on(initialize_for(OrgId::parse(OWNER)?))?;
        runtime()?.block_on(exercise(init.core, &dir, &seal, race))
    };
    assert_eq!(run(false)?, run(true)?);
    Ok(())
}
