//! Encrypted native disclosure and durable audit failures.
#![forbid(unsafe_code)]
#[expect(
    dead_code,
    unused_macros,
    reason = "Use the typed query port and full native receipts"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantCtx, TenantId};
use aifina_ports::SemanticQuery;
use aifina_store_sqlite::{
    adapters::{
        self,
        journal::{self, analytics},
    },
    rusqlite::Connection,
    standalone_db_opener::{
        DeviceProfile, SqliteLifecycleHost, SyncProfile, open_hardened_connection,
    },
};
use aifina_testkit::{
    analytics_visibility_scenario::*,
    document_scenario::Call,
    journal_compaction_scenario::{Check, Issued, LEGACY, OWNER, replay},
    journal_fixture::{CASH_VERSION, JournalFixture, RECEIVABLE_VERSION},
    journal_history,
};
use journal_host::{envelope, initialize_for};

type Core = flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>;

fn keys(db: &Connection) -> Check<Vec<String>> {
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    let list:Vec<String>=db.prepare("SELECT t.name||':'||f.[table]||':'||group_concat(f.[from]||'='||f.[to],',' ORDER BY f.seq)
      FROM sqlite_schema t,pragma_foreign_key_list(t.name) f
      WHERE t.type='table' AND t.name LIKE 'fin_journal_%'
      GROUP BY t.name,f.id ORDER BY 1")?.query_map([],|r|r.get(0))?.collect::<Result<_,_>>()?;
    for side in ["debit", "credit"] {
        assert!(list.contains(&format!("fin_journal_corr_pair:fin_journal_line:org_id=org_id,entry_id=entry_id,{side}_line_no=line_no")));
    }
    Ok(list)
}

#[test]
fn historical_sensitive_pair_stays_private_after_two_upgrades() -> Check {
    let dir = tempfile::tempdir()?;
    let key = zeroize::Zeroizing::new([42; 32]);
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
    let clean = keys(&fresh)?;
    {
        let (db, _lock) = open("old.db")?;
        db.execute_batch(&journal_history::predecessor_schema(false)?)?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        adapters::coa::apply_coa_dimensions_migration(&db)?;
        db.execute_batch(&journal_history::history(false))?;
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[LEGACY])?;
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
        assert_eq!(keys(&db)?, clean);
        assert_eq!(
            db.query_row(journal_history::RECOVERED, [], |r| r.get::<_, i64>(0))?,
            1
        );
        let witness:(String,String,i64)=db.query_row("SELECT id,request_hash,sequence FROM fin_journal_entry WHERE org_id=?1 AND is_sensitive_entry",[LEGACY],|r|r.try_into())?;
        assert_eq!(witness.0, "jrn_01J00000000000000000000001");
        assert_eq!((witness.1.len(), witness.2), (64, 37));
        if let Some(first) = &previous {
            assert_eq!(first, &witness);
        } else {
            previous = Some(witness);
        }
        let contour: (bool, Option<i64>) = db.query_row(
            include_str!(
                "../../aifina-store-sqlite/sql/universal_journal/queries/turnover_contour.sql"
            ),
            (
                LEGACY,
                "MGMT",
                "USD",
                "2026-03-06",
                "2026-03-06",
                37,
                false,
                "*",
            ),
            |r| r.try_into(),
        )?;
        assert_eq!(contour, (true, None));
    }
    Ok(())
}

async fn send(core: &Core, org: &OrgId, call: Call) -> Check<Issued> {
    let r = dispatch_command(core, envelope(org, call)?).await?;
    Ok((r.aggregate_id, r.cmd_receipt_id, r.idempotency_replayed))
}
async fn audit(host: &SqliteLifecycleHost, c: &TenantCtx) -> Check<(i64, i64)> {
    let tx = host.begin_immediate_write().await?;
    Ok(tx
        .conn()?
        .query_row(AUDITS, [c.org_id.as_str()], |r| r.try_into())?)
}
async fn faults(host: &SqliteLifecycleHost, q: &dyn SemanticQuery, c: &TenantCtx) -> Check {
    let before = audit(host, c).await?;
    full(q.execute(c, request(8, true, false)).await?, 8, true, 100)?;
    let expected = (before.0 + 1, before.1 + 6);
    assert_eq!(audit(host, c).await?, expected);
    for ddl in [
        "CREATE TRIGGER reject_audit BEFORE INSERT ON authz_read_audit BEGIN SELECT RAISE(ABORT,'audit unavailable'); END;",
        "CREATE TABLE audit_parent(id TEXT PRIMARY KEY) STRICT;
         CREATE TABLE audit_child(id TEXT REFERENCES audit_parent(id) DEFERRABLE INITIALLY DEFERRED) STRICT;
         CREATE TRIGGER reject_audit AFTER INSERT ON authz_read_audit BEGIN INSERT INTO audit_child VALUES(NEW.id); END;",
    ]{
        let tx=host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(ddl)?;
        tx.commit()?;
        problem(q.execute(c,request(8,true,false)).await.err().ok_or("published on failed audit")?,503,AUDIT);
        assert_eq!(audit(host,c).await?,expected);
        let tx=host.begin_immediate_write().await?;
        tx.conn()?.execute_batch("DROP TRIGGER reject_audit; DROP TABLE IF EXISTS audit_child; DROP TABLE IF EXISTS audit_parent;")?;
        tx.commit()?;
    }
    Ok(())
}
async fn peers(core: &Core, others: &[TenantCtx]) -> Check {
    let (host, _, q, c) = core.settlement_ports();
    let owner = c?;
    for (peer, n) in others.iter().zip([11, 17]) {
        isolated(&q, peer, n).await?;
        let err = dispatch_command(core, envelope(&peer.org_id, last()?)?)
            .await
            .err()
            .ok_or("foreign write")?;
        assert_eq!(
            (err.status, err.code.as_str(), err.r#type.as_str()),
            (
                403,
                "aifina.auth.org_mismatch",
                "urn:aifina:problem:auth:org_mismatch"
            )
        );
        let tx = host.begin_immediate_write().await?;
        let counts = |ctx: &TenantCtx| -> Check<(i64, i64)> {
            tx.conn()?.query_row("SELECT count(*),sum(base_amount_minor) FROM fin_journal_corr_pair WHERE org_id=?1",
            [ctx.org_id.as_str()],|r|r.try_into()).map_err(Into::into)
        };
        assert_eq!(counts(peer)?, (1, n));
        assert_eq!(counts(&owner)?, (35, 1008));
    }
    Ok(())
}

// The second peer has one real debit/credit pair of 17. Extend its projection
// in balanced pairs, keeping the account and direction cardinality fixed.
async fn scan_limit(host: &SqliteLifecycleHost, q: &dyn SemanticQuery, c: &TenantCtx) -> Check {
    let mut next = 0_i64;
    for stop in [999_998, 999_999] {
        while next < stop {
            let end = (next + 25_000).min(stop);
            let tx = host.begin_immediate_write().await?;
            let inserted = tx.conn()?.execute(
                "WITH RECURSIVE numbers(i) AS (SELECT ?2 UNION ALL SELECT i+1 FROM numbers WHERE i+1<?3)
                 INSERT INTO rpt_bucket_delta(org_id,id,source_id,entry_id,book_code,period_id,
                   account_version_id,currency,turnover_dr,turnover_cr,stripe,committed_seq,is_sensitive_entry,direction_id)
                 SELECT org_id,printf('jln_%026d',i),printf('jln_%026d',i),id,book_code,occurred_on,
                   CASE i%2 WHEN 0 THEN ?4 ELSE ?5 END,functional_currency,1-i%2,i%2,sequence%16,
                   sequence,is_sensitive_entry,direction_id
                 FROM fin_journal_entry CROSS JOIN numbers WHERE org_id=?1 AND occurred_on='2026-03-12'",
                (c.org_id.as_str(), next, end, CASH_VERSION, RECEIVABLE_VERSION),
            )?;
            assert_eq!(inserted, usize::try_from(end - next)?);
            tx.commit()?;
            next = end;
        }
        let result = q.execute(c, request(12, false, false)).await;
        if stop == 999_998 {
            full(result?, 12, false, 500_016)?;
        } else {
            problem(
                result.err().ok_or("published 1,000,001 facts")?,
                422,
                "aifina.analytics.cost_ceiling_exceeded",
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn scoped_cohorts_and_durable_audit() -> Check {
    let (_root, dir, seal, org, init) = initialize_for(OrgId::parse(OWNER)?).await?;
    let core = init.core;
    let (others, control, issued, after) = {
        let (host, _, q, c) = core.settlement_ports();
        let c = c?;
        let others = [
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
        for p in std::iter::once(&c).chain(&others) {
            db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[p.org_id.as_str(),p.tenant_id.as_str()])?;
            db.execute_batch(&setup(&p.org_id)?)?;
        }
        for (p, n) in others.iter().zip([11, 17]) {
            let entry = aifina_core::JournalEntryId::generate();
            let mut fact = JournalFixture::new(
                p.org_id.as_str(),
                p.actor_id.as_str(),
                entry.as_str(),
                "2026-03-12",
                CASH_VERSION,
                RECEIVABLE_VERSION,
            );
            fact.currency = "USD";
            fact.amount = n;
            db.execute_batch(&fact.sql()?.complete())?;
        }
        let control = keys(db)?;
        tx.commit()?;
        seed(async |call| send(&core, &org, call).await).await?;
        verify(&q, &c).await?;
        faults(host, &q, &c).await?;
        let scoped = reader(&c, A, false);
        let tx = host.begin_immediate_write().await?;
        let call = last()?;
        journal::dispatch(
            tx.conn()?,
            &c,
            call.key,
            &call.body,
            &call.idempotency,
            1_780_000_000_000,
        )?;
        sealed(q.execute(&scoped, request(10, false, true)).await?, None)?;
        drop(tx);
        sealed(q.execute(&scoped, request(10, false, true)).await?, None)?;
        let gate = tokio::sync::Barrier::new(2);
        let (issued, prior) = tokio::join!(
            async {
                gate.wait().await;
                send(&core, &org, last()?).await
            },
            async {
                let result = q.execute(&scoped, request(10, false, true)).await;
                gate.wait().await;
                result
            }
        );
        sealed(prior?, None)?;
        sealed(
            q.execute(&scoped, request(10, false, true)).await?,
            Some(100),
        )?;
        // Interrupt compaction, then retry after reopening the encrypted store.
        assert_eq!(
            analytics::compact(&host.begin_immediate_write().await?, &org)?,
            70
        );
        peers(&core, &others).await?;
        (others, control, issued?, audit(host, &c).await?)
    };
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let core = open_local_core(
        dir,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal,
    )
    .await?;
    replay(&issued, send(&core, &org, last()?).await?);
    let (host, _, q, c) = core.settlement_ports();
    let c = c?;
    assert_eq!(audit(host, &c).await?, after);
    let tx = host.begin_immediate_write().await?;
    assert_eq!(keys(tx.conn()?)?, control);
    assert_eq!(analytics::compact(&tx, &org)?, 70);
    tx.commit()?;
    verify(&q, &c).await?;
    sealed(
        q.execute(&reader(&c, A, false), request(10, false, true))
            .await?,
        Some(100),
    )?;
    peers(&core, &others).await?;
    cells(&q, &others[0], async |sql: String| {
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(&sql)?;
        tx.commit()?;
        Ok(())
    })
    .await?;
    scan_limit(host, &q, &others[1]).await?;
    shutdown_graceful(&core, 5000).await?;
    Ok(())
}
