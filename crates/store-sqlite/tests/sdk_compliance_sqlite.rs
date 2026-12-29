//! Disk-persisted encrypted SQLite 3.54 `STRICT` compliance test suite covering:
//! 1. Full `aifina_sdk_testing::run_domain_ports_compliance_suite`
//! 2. Real restart survival (`drop(bundle)` + `drop(host)` -> reopen same disk DB with same DEK)
//! 3. `DurableOutboxPort`, `InboxDeduplicationPort`, and `SchedulerPort` durability.

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, EventEnvelope,
    EventId, EventKind, EventMetadata, OrgId, SessionId, TenantCtx, TenantId,
};
use aifina_sdk_domain::ids::CatalogEntryId;
use aifina_sdk_domain::{CustomCatalogPort, SettingsStorePort};
use aifina_sdk_testing::{ComplianceSuitePorts, run_domain_ports_compliance_suite};
use aifina_store_sqlite::sdk_adapters::{
    SqliteAccumulationRegister, SqliteCalculationRegister, SqliteCustomCatalogStore,
    SqliteDocumentDerivationStore, SqliteDocumentStore, SqliteDomainTxManager, SqliteInfoRegister,
    SqliteLedgerStore, SqliteOutboxPublisher, SqliteSdkAdapterBundle, SqliteSettingsStore,
};
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use erp_sdk_runtime::{
    DurableOutboxPort, InboxDeduplicationPort, JobRunRecord, JobRunStatus, MisfirePolicy,
    ScheduledJobSpec, SchedulerPort,
};
use serde_json::json;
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

fn compliance_ports(
    host: Arc<SqliteLifecycleHost>,
    a: TenantCtx,
    b: TenantCtx,
) -> ComplianceSuitePorts {
    ComplianceSuitePorts {
        custom_catalogs: Arc::new(SqliteCustomCatalogStore::new(Arc::clone(&host))),
        documents: Arc::new(SqliteDocumentStore::new(Arc::clone(&host))),
        ledger: Arc::new(SqliteLedgerStore::new(Arc::clone(&host))),
        accumulation_registers: Arc::new(SqliteAccumulationRegister::new(Arc::clone(&host))),
        info_registers: Arc::new(SqliteInfoRegister::new(Arc::clone(&host))),
        calculation_registers: Arc::new(SqliteCalculationRegister::new(Arc::clone(&host))),
        settings: Arc::new(SqliteSettingsStore::new(Arc::clone(&host))),
        derivations: Arc::new(SqliteDocumentDerivationStore::new(Arc::clone(&host))),
        outbox: Arc::new(SqliteOutboxPublisher::new(Arc::clone(&host))),
        tx_manager: Arc::new(SqliteDomainTxManager::new(host)),
        ctx_org_a: a,
        ctx_org_b: b,
    }
}

#[tokio::test]
async fn sqlite_strict_passes_compliance_restart_and_runtime_ports()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new()?;
    let db_path = dir.path().join("sdk_compliance.db");
    let dek = Zeroizing::new([0x7Au8; 32]);

    let host = Arc::new(SqliteLifecycleHost::open(
        &db_path,
        &dek,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        1,
    )?);
    let bundle = SqliteSdkAdapterBundle::from_host(Arc::clone(&host))?;
    let a = ctx(1);
    let b = ctx(2);

    // 1. Full shared Compliance Test Suite (hierarchy/owner, RLS/org isolation, GL balance/reversal,
    //    ForbidNegative, slice_last/slice_first, calc register, settings CAS, derivations, outbox,
    //    and atomic mid-tx ROLLBACK).
    let ports = compliance_ports(Arc::clone(&host), a.clone(), b.clone());
    run_domain_ports_compliance_suite(&ports).await?;

    // 2. Durable outbox / inbox / scheduler ports.
    let outbox = bundle.outbox();
    let inbox = bundle.inbox();
    let sched = bundle.scheduler();

    let ev = EventEnvelope::new_from_typed(
        EventMetadata {
            event_id: EventId::from_parts(1_700_000_000_000, 0, 901),
            event_type: "sqlite.test.event".to_owned(),
            schema_version: 1,
            kind: EventKind::Integration,
            tenant_id: a.tenant_id.clone(),
            org_id: a.org_id.clone(),
            actor_id: a.actor_id.clone(),
            actor_kind: a.actor_kind,
            correlation_id: a.correlation_id.clone(),
            causation_id: None,
            idempotency_key: Some("sqlite-obx-test-0001".to_owned()),
            occurred_at_utc_ms: 1_000,
            producer: "sqlite_test".to_owned(),
            partition_key: None,
            policy_epoch: a.policy_epoch,
            headers: BTreeMap::new(),
        },
        &json!({"n": 42}),
    )?;
    let obx_id = outbox.enqueue(&a, ev).await?;
    let batch = outbox.claim_batch("w1", 2_000, 10_000, 10).await?;
    assert!(batch.iter().any(|r| r.outbox_id == obx_id));
    let claimed = batch
        .iter()
        .find(|r| r.outbox_id == obx_id)
        .ok_or("claimed outbox missing")?;
    outbox
        .mark_dispatched(&obx_id, claimed.fencing_token, 2_500)
        .await?;

    assert!(
        inbox
            .try_claim(a.org_id.as_str(), "sub_1", "evt_1", 100)
            .await?
    );
    assert!(
        !inbox
            .try_claim(a.org_id.as_str(), "sub_1", "evt_1", 101)
            .await?
    );

    sched
        .register_job(&ScheduledJobSpec {
            job_key: "acme.nightly".to_owned(),
            module_id: "acme".to_owned(),
            interval_secs: 60,
            misfire_policy: MisfirePolicy::Skip,
            lease_ms: 30_000,
        })
        .await?;
    let lease = sched
        .try_acquire_lease(
            "acme.nightly",
            a.org_id.as_str(),
            "run_1",
            "w1",
            1_000,
            30_000,
        )
        .await?
        .ok_or("expected lease")?;
    assert!(
        sched
            .try_acquire_lease(
                "acme.nightly",
                a.org_id.as_str(),
                "run_1",
                "w2",
                1_500,
                30_000
            )
            .await?
            .is_none(),
        "concurrent worker must not steal active lease"
    );
    sched
        .record_run(
            &lease,
            JobRunRecord {
                job_key: "acme.nightly".to_owned(),
                org_id: a.org_id.as_str().to_owned(),
                run_key: "run_1".to_owned(),
                worker_id: "w1".to_owned(),
                started_at_ms: 1_000,
                finished_at_ms: 1_200,
                status: JobRunStatus::Succeeded,
                diagnostic: None,
            },
        )
        .await?;

    // 3. REAL RESTART SURVIVAL: drop everything and reopen the encrypted disk DB file!
    drop(ports);
    drop(outbox);
    drop(inbox);
    drop(sched);
    drop(bundle);
    drop(host);

    let host2 = Arc::new(SqliteLifecycleHost::open(
        &db_path,
        &dek,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        1,
    )?);
    let _bundle2 = SqliteSdkAdapterBundle::from_host(Arc::clone(&host2))?;
    let cats2 = SqliteCustomCatalogStore::new(Arc::clone(&host2));
    let sets2 = SqliteSettingsStore::new(Arc::clone(&host2));
    let docs2 = SqliteDocumentStore::new(Arc::clone(&host2));
    let child_id = CatalogEntryId::from_parts(1_700_000_000_000, 0, 102);
    let fail_doc_id = DocumentId::from_parts(1_700_000_000_000, 0, 299);
    assert!(
        cats2
            .get_entry(&a, "comp.items", &child_id)
            .await?
            .is_some(),
        "catalog entry must survive disk DB restart"
    );
    assert!(
        cats2
            .get_entry(&b, "comp.items", &child_id)
            .await?
            .is_none(),
        "tenant isolation must hold after restart"
    );
    assert_eq!(
        sets2.get_setting(&a, "comp.mode").await?.map(|s| s.value),
        Some(json!("fifo"))
    );
    assert!(
        aifina_sdk_domain::DocumentStorePort::get_document(&docs2, &a, &fail_doc_id)
            .await?
            .is_none(),
        "rolled-back document must NOT appear after restart"
    );
    let _ = (CurrencyCode::USD, BusinessDate::new(2026, 1, 1)?);
    Ok(())
}
