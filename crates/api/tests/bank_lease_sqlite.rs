//! Sealed SQLite worker and populated connection upgrades.
#[path = "support/bank_lease.rs"]
mod bank_lease;
#[expect(dead_code, reason = "Use just the shared tenant context")]
#[path = "support/journal_host.rs"]
mod journal_host;
use bank_lease::*;
use ed25519_dalek::SigningKey;
use aifina_core::{TenantCtx, TenantId};
use rusqlite::Connection;
use std::sync::{Arc, RwLock};
use aifina_store_pg::metadata_database as database;
use aifina_store_sqlite::{
    adapters::tax,
    local_authority_anchor::{AuthoritySealPayload, LocalAuthorityAnchor, LocalDbAuthorityState},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
    treasury::SqliteBankStore,
};
use aifina_treasury::sync_worker::*;
const DB: &str = "unused";

struct Local(tempfile::TempDir);
impl Local {
    fn new() -> Check<Self> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir(dir.path().join("db"))?;
        Ok(Self(dir))
    }
    fn open(&self) -> Check<Arc<SqliteBankStore>> {
        let home = self.0.path().join("db");
        let seal = self.0.path().join("seal");
        let signer = SigningKey::from_bytes(&[29; 32]);
        let anchor = if seal.exists() {
            LocalAuthorityAnchor::load_and_verify(
                seal,
                &home,
                signer.verifying_key(),
                &LocalDbAuthorityState {
                    lineage_id: "local".into(),
                    writer_epoch: 1,
                    effect_seq: 0,
                    doc_numbers: Default::default(),
                },
            )?
        } else {
            LocalAuthorityAnchor::initialize_new(
                seal,
                &home,
                AuthoritySealPayload {
                    origin_lineage_id: "local".into(),
                    active_lineage_id: "local".into(),
                    expected_writer_epoch: 1,
                    high_water_effect_seq: 0,
                    high_water_doc_numbers: Default::default(),
                },
                &signer,
            )?
        };
        let host = SqliteLifecycleHost::open(
            home.join("bank.db"),
            &[7; 32].into(),
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )?;
        Ok(Arc::new(SqliteBankStore(
            Arc::new(host),
            Arc::new(RwLock::new(anchor)),
        )))
    }

    async fn seed(
        &self,
        c: &TenantCtx,
        legacy: Option<bool>,
    ) -> Check<(Arc<SqliteBankStore>, String)> {
        let store = self.open()?;
        let tx = store.0.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute_batch("CREATE TABLE _aifina_authority_state(id INTEGER PRIMARY KEY,writer_epoch INTEGER,active_lineage_id TEXT) STRICT;
          INSERT INTO _aifina_authority_state VALUES(1,1,'local');
          CREATE TABLE core_organization(id TEXT PRIMARY KEY,tenant_account_id TEXT,settings TEXT NOT NULL DEFAULT '{}') STRICT;")?;
        db.execute(
            "INSERT INTO core_organization(id,tenant_account_id) VALUES(?1,?2)",
            [c.org_id.as_str(), c.tenant_id.as_str()],
        )?;
        let outbox = aifina_schema_gen::baseline_table_specs()
            .into_iter()
            .find(|t| t.name == "sync_outbox")
            .ok_or("outbox")?;
        db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &outbox,
        )?)?;
        if let Some(pending) = legacy {
            db.execute_batch(&predecessor(false, pending))?;
            assert!(!db.column_exists(None, "bnk_connection", "refresh_job_id")?);
        } else {
            tax::migrate(db)?;
        }
        db.execute_batch(&parents(c.org_id.as_str()))?;
        if legacy == Some(true) {
            db.execute_batch("UPDATE bnk_connection SET expires_at_ms=700,refresh_pending=1")?;
        }
        tax::migrate(db)?;
        let job = enqueue(db, c, "renew")?;
        tx.commit()?;
        Ok((store, job))
    }
}

fn enqueue(db: &Connection, c: &TenantCtx, tag: &str) -> Check<String> {
    let call = qr(tag);
    let request = TenantCtx {
        correlation_id: aifina_core::CommandReceiptId::generate(),
        ..c.clone()
    };
    let receipt = tax::command(db, &request, call.key, &call.body, &call.idempotency, 1)?;
    let v: serde_json::Value = serde_json::from_str(&receipt)?;
    assert_eq!(v["status"], "QUEUED");
    Ok(v["aggregateId"].as_str().ok_or("job")?.to_owned())
}
async fn close(store: Arc<SqliteBankStore>) -> Check {
    store.0.suspend_or_shutdown(true).await?;
    Ok(())
}

#[tokio::test]
async fn connection_history_and_links_survive_encrypted_reopen() -> Check {
    let c = journal_host::ctx();
    for (legacy, expected) in [
        (None, (7, 9, 0, 0)),
        (Some(false), (7, 9, 0, 0)),
        (Some(true), (7, 9, 1, 700)),
    ] {
        let file = Local::new()?;
        let (store, _) = file.seed(&c, legacy).await?;
        close(store).await?;
        let store = file.open()?;
        let tx = store.0.begin_immediate_write().await?;
        let db = tx.conn()?;
        tax::migrate(db)?;
        let row: (i64, i64, i64, i64) = db.query_row(HISTORY, [c.org_id.as_str()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        assert_eq!(row, expected);
        assert_eq!(
            db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
            1
        );
        assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
        for (table, parent, column) in [
            ("bnk_account", "bnk_connection", "connection_id"),
            ("bnk_sbp_qr", "bnk_account", "account_id"),
        ] {
            let mut stmt=db.prepare("SELECT group_concat(\"from\"||'='||\"to\",',' ORDER BY seq) FROM pragma_foreign_key_list(?1) WHERE \"table\"=?2 GROUP BY id")?;
            let keys = stmt
                .query_map([table, parent], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(keys, [format!("org_id=org_id,{column}=id")]);
        }
        for sql in BAD_STATE {
            let e = db.execute(sql, []).expect_err("invalid lease");
            assert_eq!(
                e.sqlite_error().map(|e| e.extended_code),
                Some(rusqlite::ffi::SQLITE_CONSTRAINT_CHECK)
            );
        }
        tx.commit()?;
        if legacy == Some(true) {
            assert!(matches!(
                claim(&store, &c, "renew", 900000).await?,
                Progress::Idle
            ));
        }
        close(store).await?;
    }
    Ok(())
}

async fn claim(
    store: &SqliteBankStore,
    c: &TenantCtx,
    tag: &str,
    now: i64,
) -> Result<Progress, aifina_core::ProblemDetails> {
    store
        .apply(c, Transition::Claim(qr(tag).idempotency), now)
        .await
}

#[tokio::test]
async fn gateway_io_releases_writer_and_recovery_requires_matching_evidence() -> Check {
    let file = Local::new()?;
    let c = journal_host::ctx();
    let (store, job) = file.seed(&c, None).await?;
    let mut wrong = c.clone();
    wrong.tenant_id = TenantId::generate();
    let err = claim(&store, &wrong, "renew", 1000)
        .await
        .err()
        .ok_or("wrong tenant")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "aifina.authz.access_denied")
    );
    exercise(store.clone(), &c, &job, false).await?;
    close(store).await?;
    let store = file.open()?;
    let tx = store.0.begin_immediate_write().await?;
    tax::migrate(tx.conn()?)?;
    assert_eq!(
        tx.conn()?
            .query_row(PENDING, [c.org_id.as_str()], |r| r.get::<_, i64>(0))?,
        1
    );
    tx.commit()?;
    exercise(store.clone(), &c, &job, true).await?;
    let tx = store.0.begin_immediate_write().await?;
    assert_eq!(
        tx.conn()?
            .query_row(ROTATED, [c.org_id.as_str()], |r| r.get::<_, i64>(0))?,
        1
    );
    tx.commit()?;
    close(store).await
}

fn ready(p: Progress) -> Check<Box<Reservation>> {
    if let Progress::Ready(w) = p {
        Ok(w)
    } else {
        Err("expected reservation".into())
    }
}
fn rotated() -> Check<Reply> {
    Ok(Reply::Rotated(Rotation {
        new_secret_ref: "sec_01J00000000000000000000002".to_string().try_into()?,
        expires_at_ms: 999000,
    }))
}

#[tokio::test]
async fn current_unauthorized_reserves_once_and_delayed_completions_are_inert() -> Check {
    let file = Local::new()?;
    let c = journal_host::ctx();
    let (store, job) = file.seed(&c, None).await?;
    let tx = store.0.begin_immediate_write().await?;
    tx.conn()?
        .execute("UPDATE bnk_connection SET expires_at_ms=250000", [])?;
    enqueue(tx.conn()?, &c, "old")?;
    tx.commit()?;
    let old = ready(claim(&store, &c, "old", 1000).await?)?;
    let current = ready(claim(&store, &c, "renew", 1200).await?)?;
    assert!(matches!(current.operation, Operation::Qr(_)));
    let ack = |work, reply, now| store.apply(&c, Transition::Complete(work, reply), now);
    let exchange = ready(ack(current, Reply::Unauthorized, 1400).await?)?;
    assert!(matches!(exchange.operation, Operation::Refresh));
    assert_eq!(exchange.job.as_str(), job);
    assert_eq!(
        (
            exchange.lease.expected_generation,
            exchange.lease.fencing_token_seq
        ),
        (7, 10)
    );
    assert!(matches!(
        ack(old.clone(), Reply::Unauthorized, 1500).await?,
        Progress::Idle
    ));
    assert!(matches!(
        ack(exchange.clone(), rotated()?, 16400).await?,
        Progress::Idle
    ));
    let recovery = ready(claim(&store, &c, "renew", 16400).await?)?;
    assert!(matches!(recovery.operation, Operation::RefreshStatus));
    let unused = RefreshStatus {
        org_id: c.org_id.clone(),
        connection_id: CONN.parse()?,
        provider: "tochka".into(),
        job_id: job.parse()?,
        generation: 7,
        fence: 11,
        outcome: RefreshOutcome::Unused { fenced_through: 10 },
    };
    assert!(matches!(
        ack(recovery, Reply::Status(unused), 16401).await?,
        Progress::Applied
    ));
    let fresh = ready(claim(&store, &c, "renew", 16600).await?)?;
    assert!(matches!(fresh.operation, Operation::Refresh));
    assert_eq!(fresh.lease.fencing_token_seq, 12);
    assert!(matches!(
        ack(exchange, rotated()?, 16610).await?,
        Progress::Idle
    ));
    assert!(matches!(
        ack(fresh.clone(), rotated()?, 16620).await?,
        Progress::Applied
    ));
    assert!(matches!(
        ack(fresh, rotated()?, 16630).await?,
        Progress::Idle
    ));
    assert!(matches!(
        ack(old, Reply::Unauthorized, 17000).await?,
        Progress::Idle
    ));
    let tx = store.0.begin_immediate_write().await?;
    let n:i64=tx.conn()?.query_row("SELECT count(*) FROM bnk_connection c JOIN bnk_sync_job j ON c.id=j.connection_id AND c.org_id=j.org_id
    WHERE j.request_key='metadata-contract-old' AND j.state='DISPATCHING' AND c.token_generation=8 AND c.fencing_token_seq=12
      AND c.refresh_pending=0 AND c.expires_at_ms=999000 AND c.proxyma_secret_ref='sec_01J00000000000000000000002'",[],|r|r.get(0))?;
    assert_eq!(n, 1);
    tx.commit()?;
    close(store).await
}

#[tokio::test]
async fn overflow_rolls_back_quota_and_stale_writer_is_fenced() -> Check {
    let file = Local::new()?;
    let c = journal_host::ctx();
    let (store, _) = file.seed(&c, None).await?;
    for (generation, fence, now) in [
        (i64::MAX, 9, 1000),
        (7, i64::MAX, 1000),
        (7, 9, i64::MAX - 1000),
    ] {
        let tx = store.0.begin_immediate_write().await?;
        tx.conn()?.execute(
            "UPDATE bnk_connection SET token_generation=?1,fencing_token_seq=?2",
            (generation, fence),
        )?;
        tx.commit()?;
        let err = claim(&store, &c, "renew", now)
            .await
            .err()
            .ok_or("overflow")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.bank.invalid_request")
        );
    }
    let tx = store.0.begin_immediate_write().await?;
    assert_eq!(
        tx.conn()?
            .query_row("SELECT count(*) FROM bnk_provider_quota", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    tx.commit()?;
    let w = ready(claim(&store, &c, "renew", 1000).await?)?;
    let tx = store.0.begin_immediate_write().await?;
    tx.conn()?
        .execute("UPDATE _aifina_authority_state SET writer_epoch=2", [])?;
    tx.commit()?;
    for step in [
        Transition::Admit(w.clone()),
        Transition::Complete(w, rotated()?),
    ] {
        let err = store.apply(&c, step, 1100).await.err().ok_or("writer")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.sys.placement_fenced")
        );
    }
    close(store).await
}

#[tokio::test]
async fn reply_after_lease_deadline_stays_pending_without_successor() -> Check {
    use std::sync::atomic::{AtomicI64, Ordering};
    struct Late(AtomicI64);
    impl BankTransport for Late {
        fn exchange<'a>(
            &'a self,
            _: &'a TenantCtx,
            w: &'a Reservation,
            now: i64,
        ) -> aifina_ports::BoxFuture<'a, Result<Reply, aifina_core::ProblemDetails>> {
            assert!(matches!(w.operation, Operation::Refresh));
            assert_eq!(now, 1000);
            self.0.store(16001, Ordering::SeqCst);
            Box::pin(async { Ok(rotated().expect("rotation")) })
        }
    }
    let file = Local::new()?;
    let c = journal_host::ctx();
    let (store, _) = file.seed(&c, None).await?;
    let gateway = Late(AtomicI64::new(1000));
    let p = process_with_clock(
        store.as_ref(),
        &gateway,
        &c,
        &qr("renew").idempotency,
        || gateway.0.load(Ordering::SeqCst),
    )
    .await?;
    assert!(matches!(p, Progress::Idle));
    let tx = store.0.begin_immediate_write().await?;
    assert_eq!(
        tx.conn()?
            .query_row(PENDING, [c.org_id.as_str()], |r| r.get::<_, i64>(0))?,
        1
    );
    tx.commit()?;
    close(store).await
}

#[tokio::test]
async fn nonrefresh_unauthorized_dispatches_only_after_committed_refresh_claim() -> Check {
    use std::sync::atomic::{AtomicI64, Ordering};
    struct Rejected(AtomicI64, Arc<SqliteBankStore>);
    impl BankTransport for Rejected {
        fn exchange<'a>(
            &'a self,
            ctx: &'a TenantCtx,
            w: &'a Reservation,
            now: i64,
        ) -> aifina_ports::BoxFuture<'a, Result<Reply, aifina_core::ProblemDetails>> {
            Box::pin(async move {
                if now == 800 {
                    assert!(matches!(w.operation, Operation::Qr(_)));
                    self.0.store(1000, Ordering::SeqCst);
                    return Ok(Reply::Unauthorized);
                }
                assert_eq!(now, 1000);
                assert!(matches!(w.operation, Operation::Refresh));
                let tx = self
                    .1
                    .0
                    .begin_immediate_write()
                    .await
                    .expect("committed claim");
                let n: i64 = tx
                    .conn()
                    .expect("writer")
                    .query_row(PENDING, [ctx.org_id.as_str()], |r| r.get(0))
                    .expect("lease");
                assert_eq!(n, 1);
                Ok(rotated().expect("rotation"))
            })
        }
    }
    let file = Local::new()?;
    let c = journal_host::ctx();
    let (store, _) = file.seed(&c, None).await?;
    let tx = store.0.begin_immediate_write().await?;
    tx.conn()?
        .execute("UPDATE bnk_connection SET expires_at_ms=250000", [])?;
    tx.commit()?;
    let gateway = Rejected(AtomicI64::new(800), store.clone());
    let p = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        process_with_clock(
            store.as_ref(),
            &gateway,
            &c,
            &qr("renew").idempotency,
            || gateway.0.load(Ordering::SeqCst),
        ),
    )
    .await??;
    assert!(matches!(p, Progress::Applied));
    let tx = store.0.begin_immediate_write().await?;
    let n:i64=tx.conn()?.query_row("SELECT count(*) FROM bnk_connection WHERE token_generation=8 AND fencing_token_seq=10
        AND refresh_pending=0 AND expires_at_ms=999000 AND proxyma_secret_ref='sec_01J00000000000000000000002'",[],|r|r.get(0))?;
    assert_eq!(n, 1);
    tx.commit()?;
    close(store).await
}
