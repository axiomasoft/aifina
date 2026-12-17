//! Real opaque handles and encrypted journal snapshots across writer interruption.
#![forbid(unsafe_code)]
#![cfg(test)]
#[expect(
    dead_code,
    unused_macros,
    reason = "Fixed organization and full receipts for the grid"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantCtx, TenantId, canonicalize_jcs_string};
use aifina_ports::SemanticQuery;
use aifina_store_sqlite::{
    adapters::{self, journal, reports::LINES},
    rusqlite::Connection,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::{
    document_scenario::Call,
    grid_windows_scenario::{self as grid, Boundary, request},
    journal_compaction_scenario::{
        Check, DELTAS, DIRECT, Fact, HISTORY, Issued, LEGACY, OWNER, post, recovered, replay,
        stream,
    },
    journal_fixture::cash_and_receivable_accounts,
    journal_history,
    report_delivery_scenario::card,
};
use journal_host::{envelope, initialize_for};
use serde_json::{Value, json};
type Core = flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>;
type Grid = flutter_rust_bridge::RustOpaqueNom<GridSession>;

async fn fetch(handle: &Grid, q: Value, status: u16) -> Check<Value> {
    match fetch_grid_window(handle, canonicalize_jcs_string(&q)?).await {
        Ok(raw) => {
            assert_eq!(status, 200, "unexpected window");
            let v: Value = serde_json::from_str(&raw)?;
            assert_eq!(raw, canonicalize_jcs_string(&v)?);
            Ok(v)
        }
        Err(e) => {
            assert_eq!(e.status, status, "{e:?}");
            Ok(json!({"code":e.code}))
        }
    }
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

async fn preview(core: &Core) -> Check {
    let schema = fetch_ui_schema_v2(core, "ledger.manual_memo".into()).await?;
    grid::screen(&serde_json::from_str(&schema)?);
    let form = open_form_session(core, "ledger.manual_memo".into(), None).await?;
    let edit = |n, minor: &str| {
        apply_form_edit(
            &form,
            canonicalize_jcs_string(&grid::edit(n, minor)).expect("edit"),
        )
    };
    for (n, minor, sequence) in [(1, "17", 1), (3, "91", 2)] {
        let v: Value = serde_json::from_str(&edit(n, minor)?)?;
        assert_eq!(v["sequence"], sequence);
        assert_eq!(
            v["patch"][0]["value"],
            json!({"minor":minor,"currency":"USD"})
        );
    }
    for n in [2, 1, 3] {
        let e = edit(n, "5").expect_err("superseded");
        assert_eq!(
            (e.status, e.code.as_str()),
            (409, "aifina.studio.stale_edit")
        );
    }
    let e = edit(4, "9007199254740993").expect_err("over ledger ceiling");
    assert_eq!(
        (e.status, e.code.as_str()),
        (422, "aifina.validation.invalid_payload")
    );
    let v: Value = serde_json::from_str(&edit(4, "93")?)?;
    assert_eq!(v["sequence"], 3);
    assert_eq!(
        v["patch"][0]["value"],
        json!({"minor":"93","currency":"USD"})
    );
    Ok(())
}

fn integrity(db: &Connection) -> Check<Vec<String>> {
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    let keys=db.prepare("SELECT t.name||':'||f.[table]||':'||group_concat(f.[from]||'='||f.[to],',' ORDER BY f.seq)
      FROM sqlite_schema t,pragma_foreign_key_list(t.name) f WHERE t.type='table' AND t.name LIKE 'fin_journal_%'
      GROUP BY t.name,f.id ORDER BY 1")?.query_map([],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
    for side in ["debit", "credit"] {
        assert!(keys.contains(&format!("fin_journal_corr_pair:fin_journal_line:org_id=org_id,entry_id=entry_id,{side}_line_no=line_no")));
    }
    Ok(keys)
}

async fn upgrade(mut ctx: TenantCtx, clean: Vec<String>) -> Check {
    ctx.org_id = OrgId::parse(LEGACY)?;
    ctx.tenant_id = TenantId::parse(&format!(
        "{}_{}",
        TenantId::PREFIX,
        LEGACY.strip_prefix("org_").ok_or("legacy org id")?
    ))?;
    ctx.read_sensitive = true;
    let dir = tempfile::tempdir()?;
    let key = zeroize::Zeroizing::new([12; 32]);
    let open = || {
        SqliteLifecycleHost::open(
            dir.path().join("history.db"),
            &key,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            1,
        )
    };
    {
        let host = open()?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute_batch(&journal_history::predecessor_schema(false)?)?;
        adapters::coa::apply_coa_dimensions_migration(db)?;
        db.execute_batch(&journal_history::history(false))?;
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,'Company','ZZ','USD','LEGAL_ENTITY',7,'ACTIVE','{}')",[LEGACY])?;
        tx.commit()?;
    }
    let mut witness = None;
    for pass in 0..2 {
        let host = open()?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        if pass == 0 {
            journal::apply_journal_migration(db)?;
            adapters::settlement::apply_settlement_migration(db)?;
            db.execute_batch("ALTER TABLE tax_period_lock RENAME TO archived_filing_locks")?;
            adapters::tax::migrate(db)?;
        }
        adapters::apply_data_plane_migrations(db)?;
        assert_eq!(integrity(db)?, clean);
        let facts = |sql: &str| -> Check<Vec<Fact>> {
            Ok(db
                .prepare(sql)?
                .query_map([LEGACY], |r| r.try_into())?
                .collect::<Result<_, _>>()?)
        };
        let digest = recovered(
            db.query_row(HISTORY, [LEGACY], |r| r.try_into())?,
            &facts(DIRECT)?,
            &facts(DELTAS)?,
        )?;
        if let Some(old) = witness.replace(digest.clone()) {
            assert_eq!(old, digest);
        }
        tx.commit()?;
        let mut q = card();
        q.filters["accountId"] = "acc_01J00000000000000000000001".into();
        let data = journal::analytics::read(&host, &ctx, q).await?.data;
        grid::history(&data)?;
    }
    Ok(())
}

async fn seed(core: &Core) -> Check<([TenantCtx; 2], TenantCtx)> {
    let (host, _, q, c) = core.settlement_ports();
    let c = c?;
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
    let serial = TenantCtx {
        org_id: OrgId::generate(),
        ..c.clone()
    };
    for p in [&c, &peers[0], &peers[1], &serial] {
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[p.org_id.as_str(),p.tenant_id.as_str()])?;
        db.execute_batch(&cash_and_receivable_accounts(p.org_id.as_str(), "USD"))?;
    }
    for n in 1..=42 {
        stage(db, &serial, post(n))?;
    }
    for peer in &peers {
        stage(db, peer, post(3))?;
    }
    tx.commit()?;
    for p in &peers {
        assert_eq!(q.execute(p, card()).await?.data["pinnedWatermark"], "1");
        let err = dispatch_command(core, envelope(&p.org_id, post(42))?)
            .await
            .expect_err("foreign write");
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.auth.org_mismatch")
        );
    }
    Ok((peers, serial))
}

fn stage(db: &Connection, c: &TenantCtx, call: Call) -> Check {
    let writer = TenantCtx {
        correlation_id: aifina_core::CommandReceiptId::generate(),
        ..c.clone()
    };
    journal::dispatch(
        db,
        &writer,
        call.key,
        &call.body,
        &call.idempotency,
        1_780_000_000_000,
    )?
    .ok_or("staged entry")?;
    Ok(())
}

#[tokio::test]
async fn pinned_native_grid_across_interruption_race_and_replay() -> Check {
    let (_root, dir, seal, org, init) = initialize_for(OrgId::parse(OWNER)?).await?;
    let core = init.core;
    let (peers, serial) = seed(&core).await?;
    preview(&core).await?;
    stream(1..=41, async |call| send(&core, &org, call).await).await?;
    let boundary = {
        let handle = open_grid_session(&core, "reports.card".into()).await?;
        for size in [0, 79, 81, 200] {
            let mut bad = request(7);
            bad["limit"] = size.into();
            assert_eq!(
                fetch(&handle, bad, 422).await?["code"],
                "aifina.studio.invalid_session"
            );
        }
        let first = Boundary::first(&fetch(&handle, request(7), 200).await?)?;
        let (host, _, q, c) = core.settlement_ports();
        let mut c = c?;
        c.read_sensitive = false;
        let tx = host.begin_immediate_write().await?;
        stage(tx.conn()?, &c, post(42))?;
        assert_eq!(q.execute(&c, card()).await?.data["pinnedWatermark"], "41");
        // Both audited reads wait for the real writer. Poll in issue order so
        // epoch 8 supersedes the older continuation before either can finish.
        let mut old = std::pin::pin!(fetch(&handle, first.next(), 422));
        let mut new = std::pin::pin!(fetch(&handle, request(8), 200));
        tokio::select! {
            biased;
            _ = &mut old => return Err("audited continuation bypassed the writer".into()),
            _ = &mut new => return Err("audited first page bypassed the writer".into()),
            () = std::future::ready(()) => {}
        }
        drop(tx);
        let (stale, current) = tokio::try_join!(old, new)?;
        assert_eq!(stale["code"], "aifina.studio.invalid_session");
        assert_eq!(current["queryEpoch"], 8);
        assert_eq!(current["pinnedWatermark"], "41");
        first
    };
    let core = restart(core, &dir, &seal).await?;
    let issued = {
        let handle = open_grid_session(&core, "reports.card".into()).await?;
        Boundary::first(&fetch(&handle, request(7), 200).await?)?;
        let barrier = tokio::sync::Barrier::new(3);
        let commit = async || {
            barrier.wait().await;
            send(&core, &org, post(42)).await
        };
        let read = async {
            barrier.wait().await;
            fetch(&handle, boundary.next(), 200).await
        };
        let (a, b, tail) = tokio::try_join!(commit(), commit(), read)?;
        boundary.tail(&tail)?;
        let (first, duplicate) = if a.2 { (b, a) } else { (a, b) };
        replay(&first, duplicate);
        boundary
            .verify(async |q, status| fetch(&handle, q, status).await)
            .await?;
        first
    };
    let reopened = restart(core, &dir, &seal).await?;
    replay(&issued, send(&reopened, &org, post(42)).await?);
    {
        let handle = open_grid_session(&reopened, "reports.card".into()).await?;
        let mut pinned = request(7);
        pinned["pinnedWatermark"] = "41".into();
        Boundary::first(&fetch(&handle, pinned, 200).await?)?;
        boundary
            .verify(async |q, status| fetch(&handle, q, status).await)
            .await?;

        let (host, _, q, c) = reopened.settlement_ports();
        let c = c?;
        grid::serial(&q, &serial, &c).await?;
        grid::seal(async |call| {
            send(&reopened, &org, call).await?;
            Ok(())
        })
        .await?;
        grid::restricted(&q, &c, &peers).await?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        let keys = integrity(db)?;
        assert!(!LINES.to_ascii_uppercase().contains("OFFSET"));
        let plan = db
            .prepare(&format!("EXPLAIN QUERY PLAN {LINES}"))?
            .query_map(
                aifina_store_sqlite::rusqlite::params![
                    OWNER,
                    "MGMT",
                    "USD",
                    "2026-03-01",
                    "2026-03-31",
                    41
                ],
                |r| r.get::<_, String>(3),
            )?
            .collect::<Result<Vec<_>, _>>()?;
        assert!(plan.iter().any(|p| p.contains("SEARCH")));
        eprintln!("SQLite grid {plan:?}");
        drop(tx);
        upgrade(c, keys).await?;
    }
    shutdown_graceful(&reopened, 5000).await?;
    Ok(())
}
