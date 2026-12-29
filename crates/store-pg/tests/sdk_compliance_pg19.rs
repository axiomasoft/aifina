//! PostgreSQL 19 `FORCE RLS` compliance test suite covering:
//! 1. Full `aifina_sdk_testing::run_domain_ports_compliance_suite` under non-superuser role
//!    (`NOSUPERUSER NOBYPASSRLS`) proving real `FORCE ROW LEVEL SECURITY` isolation.
//! 2. Mid-transaction rollback and fresh `PgPool` reconnect durability.
//! 3. `DurableOutboxPort`, `InboxDeduplicationPort`, and `SchedulerPort`.
//!
//! Skips cleanly only if `AIFINA_TEST_PG19_ADMIN_URL` / `AIFINA_TEST_PG19_APP_URL` are unset.

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, DocumentId, EventEnvelope, EventId, EventKind,
    EventMetadata, OrgId, SessionId, TenantCtx, TenantId,
};
use aifina_sdk_domain::ids::CatalogEntryId;
use aifina_sdk_domain::{CustomCatalogPort, DocumentStorePort, SettingsStorePort};
use aifina_sdk_testing::{ComplianceSuitePorts, run_domain_ports_compliance_suite};
use aifina_store_pg::sdk_adapters::{
    PgAccumulationRegister, PgCalculationRegister, PgCustomCatalogStore, PgDocumentDerivationStore,
    PgDocumentStore, PgDomainTxManager, PgInfoRegister, PgLedgerStore, PgOutboxPublisher,
    PgSdkAdapterBundle, PgSettingsStore,
};
use erp_sdk_runtime::{
    DurableOutboxPort, InboxDeduplicationPort, JobRunRecord, JobRunStatus, MisfirePolicy,
    ScheduledJobSpec, SchedulerPort,
};
use serde_json::json;
use sqlx::PgPool;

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

#[tokio::test]
async fn pg19_force_rls_passes_compliance_and_reconnect() -> Result<(), Box<dyn std::error::Error>>
{
    let Ok(admin_url) = std::env::var("AIFINA_TEST_PG19_ADMIN_URL") else {
        eprintln!("SKIPPED: AIFINA_TEST_PG19_ADMIN_URL not set");
        return Ok(());
    };
    let app_url = std::env::var("AIFINA_TEST_PG19_APP_URL")
        .map_err(|_| "AIFINA_TEST_PG19_APP_URL must be set alongside admin URL")?;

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
    let bundle = PgSdkAdapterBundle::new(app_pool.clone());
    let a = ctx(1);
    let b = ctx(2);

    let ports = ComplianceSuitePorts {
        custom_catalogs: Arc::new(PgCustomCatalogStore::new(app_pool.clone())),
        documents: Arc::new(PgDocumentStore::new(app_pool.clone())),
        ledger: Arc::new(PgLedgerStore::new(app_pool.clone())),
        accumulation_registers: Arc::new(PgAccumulationRegister::new(app_pool.clone())),
        info_registers: Arc::new(PgInfoRegister::new(app_pool.clone())),
        calculation_registers: Arc::new(PgCalculationRegister::new(app_pool.clone())),
        settings: Arc::new(PgSettingsStore::new(app_pool.clone())),
        derivations: Arc::new(PgDocumentDerivationStore::new(app_pool.clone())),
        outbox: Arc::new(PgOutboxPublisher::new(app_pool.clone())),
        tx_manager: Arc::new(PgDomainTxManager::new(app_pool.clone())),
        ctx_org_a: a.clone(),
        ctx_org_b: b.clone(),
    };
    run_domain_ports_compliance_suite(&ports).await?;

    // Verify durable outbox / inbox / scheduler on PG19.
    let outbox = bundle.outbox();
    let inbox = bundle.inbox();
    let sched = bundle.scheduler();
    let ev = EventEnvelope::new_from_typed(
        EventMetadata {
            event_id: EventId::from_parts(1_700_000_000_000, 0, 911),
            event_type: "pg19.test.event".to_owned(),
            schema_version: 1,
            kind: EventKind::Integration,
            tenant_id: a.tenant_id.clone(),
            org_id: a.org_id.clone(),
            actor_id: a.actor_id.clone(),
            actor_kind: a.actor_kind,
            correlation_id: a.correlation_id.clone(),
            causation_id: None,
            idempotency_key: Some("pg19-obx-test-00001".to_owned()),
            occurred_at_utc_ms: 1_000,
            producer: "pg19_test".to_owned(),
            partition_key: None,
            policy_epoch: a.policy_epoch,
            headers: BTreeMap::new(),
        },
        &json!({"pg19": true}),
    )?;
    let obx_id = outbox.enqueue(&a, ev).await?;
    let batch = outbox.claim_batch("pgw1", 2_000, 10_000, 10).await?;
    let claimed = batch
        .iter()
        .find(|r| r.outbox_id == obx_id)
        .ok_or("claimed outbox missing")?;
    outbox
        .mark_dispatched(&obx_id, claimed.fencing_token, 2_500)
        .await?;
    assert!(
        inbox
            .try_claim(a.org_id.as_str(), "sub_1", "evt_pg_1", 100)
            .await?
    );
    assert!(
        !inbox
            .try_claim(a.org_id.as_str(), "sub_1", "evt_pg_1", 101)
            .await?
    );

    sched
        .register_job(&ScheduledJobSpec {
            job_key: "pg.nightly".to_owned(),
            module_id: "acme".to_owned(),
            interval_secs: 60,
            misfire_policy: MisfirePolicy::Skip,
            lease_ms: 30_000,
        })
        .await?;
    let lease = sched
        .try_acquire_lease(
            "pg.nightly",
            a.org_id.as_str(),
            "run_1",
            "w1",
            1_000,
            30_000,
        )
        .await?
        .ok_or("expected PG lease")?;
    assert!(
        sched
            .try_acquire_lease(
                "pg.nightly",
                a.org_id.as_str(),
                "run_1",
                "w2",
                1_500,
                30_000
            )
            .await?
            .is_none()
    );
    sched
        .record_run(
            &lease,
            JobRunRecord {
                job_key: "pg.nightly".to_owned(),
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

    // Fresh pool reconnect durability & RLS check!
    app_pool.close().await;
    let pool2 = PgPool::connect(&app_url).await?;
    let cats2 = PgCustomCatalogStore::new(pool2.clone());
    let sets2 = PgSettingsStore::new(pool2.clone());
    let docs2 = PgDocumentStore::new(pool2.clone());
    let child_id = CatalogEntryId::from_parts(1_700_000_000_000, 0, 102);
    let fail_doc_id = DocumentId::from_parts(1_700_000_000_000, 0, 299);
    assert!(
        cats2
            .get_entry(&a, "comp.items", &child_id)
            .await?
            .is_some()
    );
    assert!(
        cats2
            .get_entry(&b, "comp.items", &child_id)
            .await?
            .is_none(),
        "FORCE RLS must block Org B reading Org A catalog entry"
    );
    assert_eq!(
        sets2.get_setting(&a, "comp.mode").await?.map(|s| s.value),
        Some(json!("fifo"))
    );
    assert!(docs2.get_document(&a, &fail_doc_id).await?.is_none());
    pool2.close().await;
    Ok(())
}
