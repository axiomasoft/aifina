//! PostgreSQL 19 `FORCE RLS` compliance test suite covering:
//! 1. Full `aifina_sdk_testing::run_domain_ports_compliance_suite` under non-superuser role
//!    (`NOSUPERUSER NOBYPASSRLS`) proving real `FORCE ROW LEVEL SECURITY` isolation.
//! 2. Mid-transaction rollback and fresh `PgPool` reconnect durability.
//! 3. `DurableOutboxPort`, `InboxDeduplicationPort`, and `SchedulerPort`.
//!
//! Skips cleanly only if `AIFINA_TEST_PG19_ADMIN_URL` / `AIFINA_TEST_PG19_APP_URL` are unset.

#[path = "../../store-sqlite/tests/support/sdk_posting.rs"]
mod sdk_posting;

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, DocumentId, EventEnvelope, EventId, EventKind,
    EventMetadata, OrgId, SessionId, TenantCtx, TenantId,
};
use aifina_sdk_domain::ids::CatalogEntryId;
use aifina_sdk_domain::{
    CustomCatalogPort, DocumentDraft, DocumentStatusTransition, DocumentStorePort,
    DomainTxManagerPort, SettingsStorePort,
};
use aifina_sdk_testing::{ComplianceSuitePorts, run_domain_ports_compliance_suite};
use aifina_sdk_workflow::DocumentStatus;
use aifina_store_pg::sdk_adapters::metadata_ddl::{
    SDK_METADATA_PG_SCHEMA_SQL, sdk_object_create, sdk_object_delete, sdk_object_patch,
};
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
    sqlx::raw_sql(SDK_METADATA_PG_SCHEMA_SQL)
        .execute(&admin_pool)
        .await?;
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

    let outbox_pool = app_pool.clone();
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
        outbox_count: Arc::new(move |tctx| {
            let pool = outbox_pool.clone();
            let oid = tctx.org_id.as_str().to_owned();
            Box::pin(async move {
                let mut tx = pool.begin().await.map_err(|e| {
                    aifina_core::ProblemDetails::from_code("aifina.db.error", e.to_string())
                        .with_status(500)
                })?;
                sqlx::query("SELECT set_config('app.org_id', $1, true)")
                    .bind(&oid)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| {
                        aifina_core::ProblemDetails::from_code("aifina.db.error", e.to_string())
                            .with_status(500)
                    })?;
                let count: i64 =
                    sqlx::query_scalar("SELECT COUNT(*) FROM sdk_outbox WHERE org_id = $1")
                        .bind(&oid)
                        .fetch_one(&mut *tx)
                        .await
                        .map_err(|e| {
                            aifina_core::ProblemDetails::from_code("aifina.db.error", e.to_string())
                                .with_status(500)
                        })?;
                tx.commit().await.map_err(|e| {
                    aifina_core::ProblemDetails::from_code("aifina.db.error", e.to_string())
                        .with_status(500)
                })?;
                u64::try_from(count).map_err(|_| {
                    aifina_core::ProblemDetails::from_code("aifina.db.error", "negative count")
                        .with_status(500)
                })
            })
        }),
        tx_manager: Arc::new(PgDomainTxManager::new(app_pool.clone())),
        ctx_org_a: a.clone(),
        ctx_org_b: b.clone(),
    };
    run_domain_ports_compliance_suite(&ports).await?;
    assert_pg_document_cas_and_race(&app_pool, &a, &b).await?;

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

    bundle
        .close_period_with_hooks(&a, "2031-02", true, None, &[])
        .await?;
    sdk_posting::check_posting_guards(&ports).await?;

    // Fresh pool reconnect durability & RLS check!
    app_pool.close().await;
    let pool2 = PgPool::connect(&app_url).await?;
    let cats2 = PgCustomCatalogStore::new(pool2.clone());
    let sets2 = PgSettingsStore::new(pool2.clone());
    let docs2 = PgDocumentStore::new(pool2.clone());
    let child_id = CatalogEntryId::from_parts(1_700_000_000_000, 0, 102);
    let aborted_create_id = DocumentId::from_parts(1_700_000_000_000, 0, 298);
    let aborted_post_id = DocumentId::from_parts(1_700_000_000_000, 0, 299);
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
    assert!(docs2.get_document(&a, &aborted_create_id).await?.is_none());
    let doc_10b = docs2
        .get_document(&a, &aborted_post_id)
        .await?
        .ok_or("pre-committed Validated v2 document (10B) must survive reconnect")?;
    assert_eq!(doc_10b.status, DocumentStatus::Validated);
    assert_eq!(doc_10b.version, 2);
    pool2.close().await;
    Ok(())
}

async fn assert_pg_document_cas_and_race(
    pool: &PgPool,
    a: &TenantCtx,
    b: &TenantCtx,
) -> Result<(), Box<dyn std::error::Error>> {
    let docs_1 = PgDocumentStore::new(pool.clone());
    let docs_2 = PgDocumentStore::new(pool.clone());
    let doc_id = DocumentId::generate();
    let created = docs_1
        .save_draft(
            a,
            DocumentDraft {
                id: Some(doc_id.clone()),
                expected_version: None,
                doc_kind: "cas.order".to_owned(),
                economic_date: aifina_core::BusinessDate::new(2026, 4, 1)?,
                party_id: None,
                currency: aifina_core::CurrencyCode::RUB,
                total: aifina_core::Money::new(10_000, aifina_core::CurrencyCode::RUB)?,
                required_capability: None,
                header: json!({}),
                lines: vec![],
            },
        )
        .await?;
    assert_eq!(created.version, 1);
    let validated = docs_1
        .transition_status(
            a,
            DocumentStatusTransition::new(
                doc_id.clone(),
                DocumentStatus::Draft,
                1,
                DocumentStatus::Validated,
            ),
        )
        .await?;
    assert_eq!(validated.version, 2);

    let tr = DocumentStatusTransition::new(
        doc_id.clone(),
        DocumentStatus::Validated,
        2,
        DocumentStatus::Posted,
    );
    let (r1, r2) = tokio::join!(
        docs_1.transition_status(a, tr.clone()),
        docs_2.transition_status(a, tr),
    );
    let (winner, loser) = match (r1, r2) {
        (Ok(w), Err(l)) | (Err(l), Ok(w)) => (w, l),
        other => return Err(format!("expected 1 Ok + 1 Err(409), got {other:?}").into()),
    };
    assert_eq!(winner.status, DocumentStatus::Posted);
    assert_eq!(winner.version, 3);
    assert_eq!(loser.status, 409);
    assert_eq!(loser.code.as_str(), "aifina.concurrency.version_conflict");

    // Posted document rejects metadata PATCH and DELETE with 409 immutable.
    let patch_posted = sdk_object_patch(
        pool,
        a,
        "cas.order",
        doc_id.as_str(),
        true,
        &json!({ "expectedVersion": 3, "fields": { "x": 1 } }),
    )
    .await
    .err()
    .ok_or("PATCH on Posted must fail")?;
    assert_eq!(patch_posted.status, 409);
    assert_eq!(patch_posted.code.as_str(), "aifina.documents.immutable");

    let del_posted = sdk_object_delete(pool, a, "cas.order", doc_id.as_str(), true, 3)
        .await
        .err()
        .ok_or("DELETE on Posted must fail")?;
    assert_eq!(del_posted.status, 409);
    assert_eq!(del_posted.code.as_str(), "aifina.documents.immutable");

    // Draft metadata CAS: missing version -> 400, stale -> 409, cross-org -> 404/false, valid PATCH/DELETE.
    let draft_rec = sdk_object_create(
        pool,
        a,
        "cas.order",
        true,
        &json!({ "economicDate": "2026-04-02", "fields": { "note": "v1" }, "lines": [] }),
    )
    .await?;
    assert_eq!(draft_rec.version, 1);
    assert_eq!(
        sdk_object_patch(
            pool,
            a,
            "cas.order",
            &draft_rec.id,
            true,
            &json!({ "fields": {} })
        )
        .await
        .err()
        .ok_or("missing version")?
        .status,
        400
    );
    assert_eq!(
        sdk_object_patch(
            pool,
            b,
            "cas.order",
            &draft_rec.id,
            true,
            &json!({ "expectedVersion": 1, "fields": {} })
        )
        .await
        .err()
        .ok_or("cross-org patch")?
        .status,
        404
    );
    assert!(
        !sdk_object_delete(pool, b, "cas.order", &draft_rec.id, true, 1).await?,
        "cross-org DELETE must not affect Org A draft"
    );
    let patched = sdk_object_patch(
        pool,
        a,
        "cas.order",
        &draft_rec.id,
        true,
        &json!({ "expectedVersion": 1, "fields": { "note": "v2" } }),
    )
    .await?;
    assert_eq!(patched.version, 2);
    assert_eq!(
        sdk_object_delete(pool, a, "cas.order", &draft_rec.id, true, 1)
            .await
            .err()
            .ok_or("stale DELETE")?
            .status,
        409
    );
    assert!(sdk_object_delete(pool, a, "cas.order", &draft_rec.id, true, 2).await?);
    assert!(!sdk_object_delete(pool, a, "cas.order", &draft_rec.id, true, 2).await?);

    // Regression: save_draft (no aux rows) -> sdk_object_patch upserts search & version rows.
    let raw_id = DocumentId::generate();
    docs_1
        .save_draft(
            a,
            DocumentDraft {
                id: Some(raw_id.clone()),
                expected_version: None,
                doc_kind: "cas.order".to_owned(),
                economic_date: aifina_core::BusinessDate::new(2026, 4, 3)?,
                party_id: None,
                currency: aifina_core::CurrencyCode::RUB,
                total: aifina_core::Money::new(500, aifina_core::CurrencyCode::RUB)?,
                required_capability: None,
                header: json!({ "note": "init" }),
                lines: vec![],
            },
        )
        .await?;
    let raw_patched = sdk_object_patch(
        pool,
        a,
        "cas.order",
        raw_id.as_str(),
        true,
        &json!({ "expectedVersion": 1, "title": "SearchableDraft", "fields": { "note": "v2" } }),
    )
    .await?;
    assert_eq!(raw_patched.version, 2);
    let lookup = aifina_store_pg::sdk_adapters::metadata_ddl::sdk_object_lookup(
        pool,
        a,
        "cas.order",
        Some("searchabledraft"),
        10,
    )
    .await?;
    assert!(
        lookup
            .iter()
            .any(|item| item["id"].as_str() == Some(raw_id.as_str())),
        "PATCH on save_draft record must upsert search index row"
    );

    // Regression: atomic doc_kind binding rejects wrong kind with 404 and leaves doc unchanged.
    let wrong_kind = PgDomainTxManager::new(pool.clone())
        .commit_atomic(
            a,
            aifina_sdk_domain::PostingTransaction {
                transition_status: Some(
                    DocumentStatusTransition::new(
                        raw_id.clone(),
                        DocumentStatus::Draft,
                        2,
                        DocumentStatus::Validated,
                    )
                    .with_expected_doc_kind("cas.other"),
                ),
                ..aifina_sdk_domain::PostingTransaction::default()
            },
        )
        .await
        .err()
        .ok_or("wrong doc_kind must fail")?;
    assert_eq!(wrong_kind.status, 404);
    assert_eq!(wrong_kind.code.as_str(), "aifina.document.not_found");
    let still_draft = docs_1
        .get_document(a, &raw_id)
        .await?
        .ok_or("draft must remain")?;
    assert_eq!(still_draft.status, DocumentStatus::Draft);
    assert_eq!(still_draft.version, 2);
    Ok(())
}
