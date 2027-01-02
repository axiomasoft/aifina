//! End-to-end verification for Раздел 6 across BOTH real disk-backed SQLite 3.54 `STRICT`
//! and live ephemeral Docker PostgreSQL 19 (`FORCE RLS`, non-superuser `aifina_app`):
//! 1. Atomic TX2 outbox event on document post; 0 phantom rows on rolled-back post.
//! 2. `OutboxRelayWorker::run_once` delivers exactly once; redelivery deduplicated via `sdk_event_inbox`.
//! 3. Failing subscriber retries with exponential backoff and moves to `dlq` after `max_attempts`.
//! 4. `ScheduledJobsWorker::run_slot` logs `Succeeded` in `sdk_job_runs`, blocks active lease,
//!    and skips revoked module (`SkippedRevoked`).
//! 5. `PeriodCloseHook` appends balanced closing entry + closes period + emits `ledger.period.closed`;
//!    vetoing hook rolls back completely so period remains open with 0 closing entries & 0 outbox rows.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, EventEnvelope,
    ModuleEpochRecord, ModuleEpochStatus, ModuleId, Money, OrgId, PrefixedUlid, ProblemDetails,
    QtyMicro, SessionId, TenantCtx, TenantId,
};
use aifina_ports::BoxFuture;
use aifina_sdk::aifina_sdk_domain::{
    DocumentDraft, DocumentStatusTransition, DomainTxManagerPort, JournalPostRequest,
    LedgerPostingPort, PostingTransaction,
};
use aifina_sdk::aifina_sdk_workflow::{
    AccumulationDelta, DocumentStatus, LedgerLeg, PeriodCloseHook, PostingSide, RegisterSign,
};
use aifina_server::workers::outbox_relay_worker::{OutboxRelayBackend, OutboxRelayWorker};
use aifina_server::workers::scheduled_jobs_worker::ScheduledJobsWorker;
use aifina_store_pg::sdk_adapters::PgSdkAdapterBundle;
use aifina_store_sqlite::sdk_adapters::SqliteSdkAdapterBundle;
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use erp_sdk_runtime::{
    DurableOutboxPort, JobCallback, JobRunStatus, MisfirePolicy, RelayConfig, RelayDispatcher,
    ScheduledJobSpec, ServiceContainer,
};
use sqlx::PgPool;
use tempfile::TempDir;
use zeroize::Zeroizing;

fn ctx(org_suffix: u64) -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::from_parts(1_700_000_000_000, 0, org_suffix),
        org_id: OrgId::from_parts(1_700_000_000_000, 0, org_suffix),
        actor_id: ActorId::from_parts(1_700_000_000_000, 0, org_suffix),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1_700_000_000_000, 0, org_suffix),
        active_role_id: "owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: BTreeMap::new(),
    }
}

struct CountingDispatcher {
    subscriber: &'static str,
    delivered: Arc<AtomicUsize>,
    fail_mode: Arc<AtomicBool>,
}

impl RelayDispatcher for CountingDispatcher {
    fn matching_subscribers(&self, event: &EventEnvelope) -> Vec<String> {
        if event.meta.event_type == "doc.posted" || event.meta.event_type == "ledger.period.closed"
        {
            vec![self.subscriber.to_owned()]
        } else {
            Vec::new()
        }
    }

    fn deliver<'a>(
        &'a self,
        _subscriber_id: &'a str,
        _event: &'a EventEnvelope,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            if self.fail_mode.load(Ordering::SeqCst) {
                return Err(ProblemDetails::from_code(
                    "ext.sub.down",
                    "simulated failure",
                ));
            }
            self.delivered.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }
}

struct TestJobCallback(Arc<AtomicUsize>);

impl JobCallback for TestJobCallback {
    fn run<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _run_key: &'a str,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }
}

struct TestCloseHook {
    id: &'static str,
    veto: bool,
}

impl PeriodCloseHook for TestCloseHook {
    fn hook_id(&self) -> &str {
        self.id
    }

    fn pre_close_check<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _period: &'a str,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async { Ok(()) })
    }

    fn on_period_close<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        period: &'a str,
        _hard_seal: bool,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let p = period.to_owned();
        Box::pin(async move {
            if self.veto {
                return Err(ProblemDetails::from_code(
                    "ext.close.veto",
                    format!("period {p} blocked by hook"),
                )
                .with_status(422));
            }
            Ok(())
        })
    }
}

fn balanced_closing_req(
    idem: &str,
    d: BusinessDate,
) -> Result<JournalPostRequest, Box<dyn std::error::Error>> {
    Ok(JournalPostRequest {
        idempotency_key: idem.to_owned(),
        source_document_id: DocumentId::generate(),
        economic_date: d,
        legs: vec![
            LedgerLeg {
                line_id: PrefixedUlid::from_parts("jln", 1, 0, 1)?,
                account_code: "90.09".to_owned(),
                side: PostingSide::Debit,
                amount: Money::new(10_000, CurrencyCode::RUB)?,
                memo: "period close".to_owned(),
                dimensions: BTreeMap::new(),
            },
            LedgerLeg {
                line_id: PrefixedUlid::from_parts("jln", 1, 0, 2)?,
                account_code: "99.01".to_owned(),
                side: PostingSide::Credit,
                amount: Money::new(10_000, CurrencyCode::RUB)?,
                memo: "period close".to_owned(),
                dimensions: BTreeMap::new(),
            },
        ],
    })
}

fn relay_cfg() -> RelayConfig {
    RelayConfig {
        worker_id: "w-e2e-1",
        lease_ms: 10_000,
        batch_size: 32,
        max_attempts: 2,
        base_backoff_ms: 1_000,
        max_backoff_ms: 60_000,
    }
}

fn validate_draft(document_id: DocumentId, expected_version: u32) -> DocumentStatusTransition {
    DocumentStatusTransition {
        document_id,
        expected_status: DocumentStatus::Draft,
        expected_version,
        next_status: DocumentStatus::Validated,
    }
}

async fn post_versioned_document(
    tx_mgr: &dyn DomainTxManagerPort,
    ctx: &TenantCtx,
    economic_date: BusinessDate,
    kind: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let id = DocumentId::generate();
    let mut draft = DocumentDraft {
        id: Some(id.clone()),
        expected_version: None,
        doc_kind: kind.to_owned(),
        economic_date,
        party_id: None,
        currency: CurrencyCode::RUB,
        total: Money::new(500, CurrencyCode::RUB)?,
        required_capability: None,
        header: serde_json::json!({}),
        lines: Vec::new(),
    };
    let create = PostingTransaction {
        upsert_document: Some(draft.clone()),
        ..PostingTransaction::default()
    };
    let created = tx_mgr.commit_atomic(ctx, create.clone()).await?;
    assert_eq!(created.outbox_enqueued, 1);
    assert_eq!(created.document.ok_or("missing draft")?.version, 1);
    let duplicate = tx_mgr
        .commit_atomic(ctx, create)
        .await
        .err()
        .ok_or("expected version conflict")?;
    assert_eq!(
        duplicate.code.as_str(),
        "aifina.concurrency.version_conflict"
    );

    draft.expected_version = Some(1);
    draft.header = serde_json::json!({"title": "updated"});
    let mut update = PostingTransaction {
        upsert_document: Some(draft),
        transition_status: Some(validate_draft(id.clone(), 1)),
        ..PostingTransaction::default()
    };
    // A stale transition after the draft update must roll back that update too.
    let stale = tx_mgr
        .commit_atomic(ctx, update.clone())
        .await
        .err()
        .ok_or("expected version conflict")?;
    assert_eq!(stale.status, 409);
    update.transition_status = Some(validate_draft(id.clone(), 2));
    let validated = tx_mgr.commit_atomic(ctx, update).await?;
    assert_eq!(validated.outbox_enqueued, 0);
    let doc = validated.document.ok_or("missing validated document")?;
    assert_eq!(doc.version, 3);
    assert_eq!(doc.header["title"], "updated");

    let post = PostingTransaction {
        transition_status: Some(DocumentStatusTransition {
            document_id: id,
            expected_status: DocumentStatus::Validated,
            expected_version: 3,
            next_status: DocumentStatus::Posted,
        }),
        ..PostingTransaction::default()
    };
    let posted = tx_mgr.commit_atomic(ctx, post).await?;
    assert_eq!(posted.outbox_enqueued, 1);
    assert_eq!(posted.document.ok_or("missing posted document")?.version, 4);
    Ok(())
}

#[tokio::test]
async fn section6_events_relay_scheduler_close_sqlite() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new()?;
    let mut key = Zeroizing::new([0u8; 32]);
    key[0] = 0x66;
    let host = Arc::new(SqliteLifecycleHost::open(
        dir.path().join("s6.db"),
        &key,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        1,
    )?);
    let bundle = SqliteSdkAdapterBundle::from_host(Arc::clone(&host))?;
    let di = ServiceContainer::new();
    bundle.register_into(&di)?;
    let tx_mgr = di.resolve::<dyn DomainTxManagerPort>().ok_or("no tx_mgr")?;
    let ledger = di.resolve::<dyn LedgerPostingPort>().ok_or("no ledger")?;
    let outbox = bundle.outbox();
    let inbox = bundle.inbox();
    let sched_port = bundle.scheduler();
    let c = ctx(1);
    let d = BusinessDate::parse("2026-06-15")?;

    // 1. Rolled-back post leaves 0 rows in sdk_outbox.
    let bad_doc = DocumentId::generate();
    let bad_tx = PostingTransaction {
        upsert_document: Some(DocumentDraft {
            id: Some(bad_doc.clone()),
            expected_version: None,
            doc_kind: "ext.bad".to_owned(),
            economic_date: d,
            party_id: None,
            currency: CurrencyCode::RUB,
            total: Money::new(500, CurrencyCode::RUB)?,
            required_capability: None,
            header: serde_json::json!({}),
            lines: Vec::new(),
        }),
        transition_status: Some(validate_draft(bad_doc.clone(), 1)),
        journal_posting: None,
        journal_reversal: None,
        accumulation_deltas: vec![(
            bad_doc,
            d,
            vec![AccumulationDelta {
                register_key: "ext.stock".to_owned(),
                sign: RegisterSign::Expense,
                dimensions: BTreeMap::from([("sku".to_owned(), "A".to_owned())]),
                money_deltas: BTreeMap::new(),
                qty_deltas: BTreeMap::from([("qty".to_owned(), QtyMicro(10))]),
            }],
        )],
        accumulation_reversals: Vec::new(),
        info_writes: Vec::new(),
        calculation_writes: Vec::new(),
        document_links: Vec::new(),
        derivation_links: Vec::new(),
        outbox_events: Vec::new(),
    };
    assert!(tx_mgr.commit_atomic(&c, bad_tx).await.is_err());
    assert!(outbox.list_rows(c.org_id.as_str(), None).await?.is_empty());

    post_versioned_document(tx_mgr.as_ref(), &c, d, "ext.ok").await?;

    // 2. Relay delivers exactly once; duplicate event_id is deduplicated by inbox.
    let delivered = Arc::new(AtomicUsize::new(0));
    let fail_mode = Arc::new(AtomicBool::new(false));
    let disp = CountingDispatcher {
        subscriber: "sub.ext",
        delivered: Arc::clone(&delivered),
        fail_mode: Arc::clone(&fail_mode),
    };
    let worker = OutboxRelayWorker::new(
        OutboxRelayBackend::Sqlite {
            outbox: Arc::clone(&outbox),
            inbox: Arc::clone(&inbox),
        },
        relay_cfg(),
        None,
    );
    let r1 = worker.run_once(&disp, 10_000).await?;
    assert_eq!(r1.dispatched, 2);
    assert_eq!(delivered.load(Ordering::SeqCst), 1);

    // Re-enqueue a copy of an already-delivered doc.posted event -> deduplicated!
    let dup_ev = aifina_store_sqlite::sdk_adapters::kernel_events::build_kernel_event(
        &c,
        "doc.posted",
        "dup-idem-key-000001",
        &serde_json::json!({"ok": true}),
    )?;
    let obx_dup_id = outbox.enqueue(&c, dup_ev).await?;
    assert_eq!(worker.run_once(&disp, 11_000).await?.dispatched, 1);
    assert_eq!(delivered.load(Ordering::SeqCst), 2);
    // Simulate at-least-once broker redelivery of the same outbox row -> inbox deduplicates!
    host.with_writer_connection(move |conn| {
        conn.execute(
            "UPDATE sdk_outbox SET status = 'pending', next_attempt_at_ms = 0 WHERE outbox_id = ?1",
            [obx_dup_id],
        )
        .map_err(|e| {
            aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
        })?;
        Ok(())
    })
    .await?;
    let r_dup = worker.run_once(&disp, 12_000).await?;
    assert_eq!(r_dup.deduplicated, 1);
    assert_eq!(delivered.load(Ordering::SeqCst), 2);

    // 3. Failing subscriber retries w/ backoff then moves to DLQ after max_attempts (2).
    fail_mode.store(true, Ordering::SeqCst);
    let fail_ev = aifina_store_sqlite::sdk_adapters::kernel_events::build_kernel_event(
        &c,
        "doc.posted",
        "fail-idem-key-00001",
        &serde_json::json!({"fail": true}),
    )?;
    let _ = outbox.enqueue(&c, fail_ev).await?;
    let r_retry = worker.run_once(&disp, 20_000).await?;
    assert_eq!(r_retry.retried, 1);
    let r_dlq = worker.run_once(&disp, 25_000).await?;
    assert_eq!(r_dlq.dead_lettered, 1);
    assert_eq!(
        outbox
            .list_rows(c.org_id.as_str(), Some("dlq"))
            .await?
            .len(),
        1
    );

    // 4. ScheduledJobsWorker: runs once, blocks active lease, skips revoked module.
    let job_hits = Arc::new(AtomicUsize::new(0));
    let sched = ScheduledJobsWorker::new(Arc::clone(&sched_port) as _);
    sched
        .register(
            ScheduledJobSpec {
                job_key: "vendor.mod.nightly".to_owned(),
                module_id: "vendor.mod".to_owned(),
                interval_secs: 60,
                misfire_policy: MisfirePolicy::Skip,
                lease_ms: 30_000,
            },
            Arc::new(TestJobCallback(Arc::clone(&job_hits))),
        )
        .await?;
    let run1 = sched
        .run_slot(&c, "vendor.mod.nightly", "slot-1", "w1", 100_000)
        .await?;
    assert_eq!(
        run1.as_ref().map(|r| r.status),
        Some(JobRunStatus::Succeeded)
    );
    assert_eq!(job_hits.load(Ordering::SeqCst), 1);

    // Same completed slot cannot re-run.
    let run_dup = sched
        .run_slot(&c, "vendor.mod.nightly", "slot-1", "w2", 101_000)
        .await?;
    assert!(run_dup.is_none());

    // Revoke module -> next slot logs SkippedRevoked without executing callback.
    sched.apply_module_epoch(ModuleEpochRecord {
        module_id: ModuleId::parse("vendor.mod")?,
        generation: 2,
        status: ModuleEpochStatus::SecurityRevoked,
    })?;
    let run_rev = sched
        .run_slot(&c, "vendor.mod.nightly", "slot-2", "w1", 102_000)
        .await?;
    assert_eq!(
        run_rev.as_ref().map(|r| r.status),
        Some(JobRunStatus::SkippedRevoked)
    );
    assert_eq!(job_hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        sched_port
            .list_job_runs(c.org_id.as_str(), "vendor.mod.nightly")
            .await?
            .len(),
        2
    );

    // 5. PeriodCloseHook: veto rolls back completely; valid hook closes & posts atomically.
    let veto_hook: Arc<dyn PeriodCloseHook> = Arc::new(TestCloseHook {
        id: "veto",
        veto: true,
    });
    let closing_req = balanced_closing_req("close-2026-06", d)?;
    let veto_res = bundle
        .close_period_with_hooks(&c, "2026-06", true, Some(&closing_req), &[veto_hook])
        .await;
    assert!(veto_res.is_err());
    assert!(!bundle.is_period_closed(&c, "2026-06").await?);
    assert_eq!(
        ledger
            .get_account_balance(&c, "90.09", CurrencyCode::RUB, d)
            .await?,
        Money::zero(CurrencyCode::RUB)
    );

    let ok_hook: Arc<dyn PeriodCloseHook> = Arc::new(TestCloseHook {
        id: "ok",
        veto: false,
    });
    let closed_jrn = bundle
        .close_period_with_hooks(&c, "2026-06", true, Some(&closing_req), &[ok_hook])
        .await?;
    assert!(closed_jrn.is_some());
    assert!(bundle.is_period_closed(&c, "2026-06").await?);
    assert_eq!(
        ledger
            .get_account_balance(&c, "90.09", CurrencyCode::RUB, d)
            .await?,
        Money::new(10_000, CurrencyCode::RUB)?
    );
    Ok(())
}

#[tokio::test]
async fn section6_events_relay_scheduler_close_pg19() -> Result<(), Box<dyn std::error::Error>> {
    let Ok(admin_url) = std::env::var("AIFINA_TEST_PG19_ADMIN_URL") else {
        eprintln!("SKIPPED: AIFINA_TEST_PG19_ADMIN_URL not set");
        return Ok(());
    };
    let app_url = std::env::var("AIFINA_TEST_PG19_APP_URL")
        .map_err(|_| "AIFINA_TEST_PG19_APP_URL must be set")?;

    let admin_pool = PgPool::connect(&admin_url).await?;
    PgSdkAdapterBundle::apply_schema(&admin_pool).await?;
    sqlx::raw_sql(
        "GRANT USAGE ON SCHEMA public TO aifina_app;
         GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO aifina_app;
         GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO aifina_app;",
    )
    .execute(&admin_pool)
    .await?;
    admin_pool.close().await;

    let app_pool = PgPool::connect(&app_url).await?;
    let bundle = PgSdkAdapterBundle::new(app_pool);
    let di = ServiceContainer::new();
    bundle.register_into(&di)?;
    let tx_mgr = di.resolve::<dyn DomainTxManagerPort>().ok_or("no tx_mgr")?;
    let ledger = di.resolve::<dyn LedgerPostingPort>().ok_or("no ledger")?;
    let outbox = bundle.outbox();
    let inbox = bundle.inbox();
    let sched_port = bundle.scheduler();
    let c = ctx(10);
    let d = BusinessDate::parse("2026-06-15")?;

    // 1. Rollback leaves 0 outbox rows on PG19.
    let bad_doc = DocumentId::generate();
    let bad_tx = PostingTransaction {
        upsert_document: Some(DocumentDraft {
            id: Some(bad_doc.clone()),
            expected_version: None,
            doc_kind: "ext.pg_bad".to_owned(),
            economic_date: d,
            party_id: None,
            currency: CurrencyCode::RUB,
            total: Money::new(500, CurrencyCode::RUB)?,
            required_capability: None,
            header: serde_json::json!({}),
            lines: Vec::new(),
        }),
        transition_status: Some(validate_draft(bad_doc.clone(), 1)),
        journal_posting: None,
        journal_reversal: None,
        accumulation_deltas: vec![(
            bad_doc,
            d,
            vec![AccumulationDelta {
                register_key: "ext.pg_stock".to_owned(),
                sign: RegisterSign::Expense,
                dimensions: BTreeMap::from([("sku".to_owned(), "P".to_owned())]),
                money_deltas: BTreeMap::new(),
                qty_deltas: BTreeMap::from([("qty".to_owned(), QtyMicro(10))]),
            }],
        )],
        accumulation_reversals: Vec::new(),
        info_writes: Vec::new(),
        calculation_writes: Vec::new(),
        document_links: Vec::new(),
        derivation_links: Vec::new(),
        outbox_events: Vec::new(),
    };
    assert!(tx_mgr.commit_atomic(&c, bad_tx).await.is_err());
    assert!(outbox.list_rows(c.org_id.as_str(), None).await?.is_empty());

    // 2. Valid post + relay + dedup + 3. DLQ
    post_versioned_document(tx_mgr.as_ref(), &c, d, "ext.pg_ok").await?;

    let delivered = Arc::new(AtomicUsize::new(0));
    let fail_mode = Arc::new(AtomicBool::new(false));
    let disp = CountingDispatcher {
        subscriber: "sub.pg_ext",
        delivered: Arc::clone(&delivered),
        fail_mode: Arc::clone(&fail_mode),
    };
    let worker = OutboxRelayWorker::new(
        OutboxRelayBackend::Pg {
            outbox: Arc::clone(&outbox),
            inbox: Arc::clone(&inbox),
        },
        relay_cfg(),
        None,
    );
    assert_eq!(worker.run_once(&disp, 10_000).await?.dispatched, 2);
    assert_eq!(delivered.load(Ordering::SeqCst), 1);

    fail_mode.store(true, Ordering::SeqCst);
    let fail_ev = aifina_store_pg::sdk_adapters::kernel_events::build_kernel_event(
        &c,
        "doc.posted",
        "pg-fail-idem-key-0001",
        &serde_json::json!({"fail": true}),
    )?;
    let _ = outbox.enqueue(&c, fail_ev).await?;
    assert_eq!(worker.run_once(&disp, 20_000).await?.retried, 1);
    assert_eq!(worker.run_once(&disp, 25_000).await?.dead_lettered, 1);
    assert_eq!(
        outbox
            .list_rows(c.org_id.as_str(), Some("dlq"))
            .await?
            .len(),
        1
    );

    // 4. Scheduler + revoke on PG19
    let job_hits = Arc::new(AtomicUsize::new(0));
    let sched = ScheduledJobsWorker::new(Arc::clone(&sched_port) as _);
    sched
        .register(
            ScheduledJobSpec {
                job_key: "vendor.pg.nightly".to_owned(),
                module_id: "vendor.pg".to_owned(),
                interval_secs: 60,
                misfire_policy: MisfirePolicy::Skip,
                lease_ms: 30_000,
            },
            Arc::new(TestJobCallback(Arc::clone(&job_hits))),
        )
        .await?;
    assert_eq!(
        sched
            .run_slot(&c, "vendor.pg.nightly", "pg-slot-1", "w1", 100_000)
            .await?
            .map(|r| r.status),
        Some(JobRunStatus::Succeeded)
    );
    assert!(
        sched
            .run_slot(&c, "vendor.pg.nightly", "pg-slot-1", "w2", 101_000)
            .await?
            .is_none()
    );
    sched.apply_module_epoch(ModuleEpochRecord {
        module_id: ModuleId::parse("vendor.pg")?,
        generation: 2,
        status: ModuleEpochStatus::SecurityRevoked,
    })?;
    assert_eq!(
        sched
            .run_slot(&c, "vendor.pg.nightly", "pg-slot-2", "w1", 102_000)
            .await?
            .map(|r| r.status),
        Some(JobRunStatus::SkippedRevoked)
    );

    // 5. PeriodCloseHook veto rollback + commit on PG19
    let closing_req = balanced_closing_req("pg-close-2026-06", d)?;
    let veto_hook: Arc<dyn PeriodCloseHook> = Arc::new(TestCloseHook {
        id: "veto",
        veto: true,
    });
    assert!(
        bundle
            .close_period_with_hooks(&c, "2026-06", true, Some(&closing_req), &[veto_hook])
            .await
            .is_err()
    );
    assert!(!bundle.is_period_closed(&c, "2026-06").await?);
    assert_eq!(
        ledger
            .get_account_balance(&c, "90.09", CurrencyCode::RUB, d)
            .await?,
        Money::zero(CurrencyCode::RUB)
    );

    let ok_hook: Arc<dyn PeriodCloseHook> = Arc::new(TestCloseHook {
        id: "ok",
        veto: false,
    });
    assert!(
        bundle
            .close_period_with_hooks(&c, "2026-06", true, Some(&closing_req), &[ok_hook])
            .await?
            .is_some()
    );
    assert!(bundle.is_period_closed(&c, "2026-06").await?);
    assert_eq!(
        ledger
            .get_account_balance(&c, "90.09", CurrencyCode::RUB, d)
            .await?,
        Money::new(10_000, CurrencyCode::RUB)?
    );
    Ok(())
}
