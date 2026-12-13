//! Encrypted report snapshots and session expiry after host replacement.
#![forbid(unsafe_code)]
#[expect(
    dead_code,
    unused_macros,
    reason = "Use typed semantic pages and full command receipts"
)]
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
    journal_compaction_scenario::{
        Check, DELTAS, DIRECT, Fact, HISTORY, LEGACY, OWNER, post, recovered,
    },
    journal_fixture::cash_and_receivable_accounts,
    journal_history,
    report_delivery_scenario::{card, verify},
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
    assert!(keys.iter().any(|k|k=="fin_journal_corr_pair:fin_journal_line:org_id=org_id,entry_id=entry_id,debit_line_no=line_no"));
    Ok(keys)
}

#[test]
fn populated_journal_reopens_twice() -> Check {
    let tmp = tempfile::tempdir()?;
    let key = zeroize::Zeroizing::new([12; 32]);
    let open = |file: &str| {
        open_hardened_connection(
            &tmp.path().join(file),
            &key,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
    };
    let (fresh, _lock) = open("clean.db")?;
    fresh.execute_batch("BEGIN IMMEDIATE")?;
    adapters::apply_data_plane_migrations(&fresh)?;
    fresh.execute_batch("COMMIT")?;
    let clean = integrity(&fresh)?;
    {
        let (db, _lock) = open("history.db")?;
        db.execute_batch(&journal_history::predecessor_schema(false)?)?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        adapters::coa::apply_coa_dimensions_migration(&db)?;
        db.execute_batch(&journal_history::history(false))?;
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,'Company','ZZ','USD','LEGAL_ENTITY',7,'ACTIVE','{}')",[LEGACY])?;
        db.execute_batch("COMMIT")?;
    }
    let mut hash = None;
    for pass in 0..2 {
        let (db, _lock) = open("history.db")?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        if pass == 0 {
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
        if let Some(old) = hash.replace(digest.clone()) {
            assert_eq!(old, digest);
        }
    }
    Ok(())
}

#[tokio::test]
async fn encrypted_delivery() -> Check {
    const STALE: &str = "AIFINA_STALE_REPORT";
    if let Some(input) = std::env::var_os(STALE) {
        let (ctx, request): (TenantCtx, QueryRequest) =
            serde_json::from_slice(&std::fs::read(input)?)?;
        let err = aifina_store_sqlite::adapters::reports::Report::compile(&ctx, request)
            .err()
            .ok_or("old signature accepted")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.analytics.scope_partial_restricted")
        );
        return Ok(());
    }
    let (root, dir, seal, org, init) = initialize_for(OrgId::parse(OWNER)?).await?;
    let core = init.core;
    let (peers, receipt) = {
        let (host, _, q, c) = core.settlement_ports();
        let mut c = c?;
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
            db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[p.org_id.as_str(),p.tenant_id.as_str()])?;
        }
        for p in [&c, &peers[0], &peers[1]] {
            db.execute_batch(&cash_and_receivable_accounts(p.org_id.as_str(), "USD"))?;
        }
        for p in &peers {
            let call = post(3);
            journal::dispatch(
                db,
                p,
                call.key,
                &call.body,
                &call.idempotency,
                1_780_000_000_000,
            )?
            .ok_or("peer entry")?;
        }
        tx.commit()?;
        for p in &peers {
            let control = q.execute(p, card()).await?;
            assert_eq!(control.data["pinnedWatermark"], "1");
            let bad = dispatch_command(&core, envelope(&p.org_id, post(2))?)
                .await
                .expect_err("foreign post");
            assert_eq!(
                (bad.status, bad.code.as_str()),
                (403, "aifina.auth.org_mismatch")
            );
        }
        dispatch_command(&core, envelope(&org, post(1))?).await?;
        let tx = host.begin_immediate_write().await?;
        let call = post(2);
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
        assert_eq!(q.execute(&c, card()).await?.data["pinnedWatermark"], "1");
        drop(tx);
        let barrier = tokio::sync::Barrier::new(2);
        let send = async || {
            barrier.wait().await;
            dispatch_command(&core, envelope(&org, post(2)).expect("fixture")).await
        };
        let (a, b) = tokio::join!(send(), send());
        let (a, b) = (a?, b?);
        assert_ne!(a.idempotency_replayed, b.idempotency_replayed);
        assert_eq!(a.cmd_receipt_id, b.cmd_receipt_id);
        let request = verify(&q, &c, &peers).await?;
        let input = root.path().join("session.json");
        std::fs::write(&input, canonicalize_jcs_bytes(&(&c, &request))?)?;
        assert!(
            std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", "encrypted_delivery"])
                .env(STALE, input)
                .status()?
                .success()
        );
        let tx = host.begin_immediate_write().await?;
        integrity(tx.conn()?)?;
        (peers, a.cmd_receipt_id)
    };
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let reopened = open_local_core(
        dir,
        OWNER.into(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal,
    )
    .await?;
    let r = dispatch_command(&reopened, envelope(&org, post(2))?).await?;
    assert!(r.idempotency_replayed);
    assert_eq!(receipt, r.cmd_receipt_id);
    let (host, _, q, c) = reopened.settlement_ports();
    let c = c?;
    let detail = verify(&q, &c, &peers).await?;
    let mut continuation = card();
    let first = q.execute(&c, card()).await?;
    continuation.cursor = first.next_cursor;
    dispatch_command(&reopened, envelope(&org, post(4))?).await?;
    let tail = q.execute(&c, continuation).await?;
    assert_eq!(tail.data["pinnedWatermark"], "2");
    assert!(tail.next_cursor.is_none());
    assert_eq!(tail.data["rows"].as_array().ok_or("tail")?.len(), 2);
    let pinned = q.execute(&c, detail).await?;
    assert_eq!(pinned.data["pinnedWatermark"], "2");
    assert_eq!(pinned.data["rows"].as_array().ok_or("detail")?.len(), 4);
    assert_eq!(q.execute(&c, card()).await?.data["pinnedWatermark"], "3");
    let tx = host.begin_immediate_write().await?;
    integrity(tx.conn()?)?;
    drop(tx);
    drop(q);
    shutdown_graceful(&reopened, 5000).await?;
    Ok(())
}
