//! Disk-persisted encrypted SQLite 3.54 `STRICT` compliance test suite covering:
//! 1. Full `aifina_sdk_testing::run_domain_ports_compliance_suite`
//! 2. Real restart survival (`drop(bundle)` + `drop(host)` -> reopen same disk DB with same DEK)
//! 3. `DurableOutboxPort`, `InboxDeduplicationPort`, and `SchedulerPort` durability.

#[path = "support/sdk_posting.rs"]
mod sdk_posting;

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, EventEnvelope,
    EventId, EventKind, EventMetadata, OrgId, SessionId, TenantCtx, TenantId,
};
use aifina_sdk_domain::ids::CatalogEntryId;
use aifina_sdk_domain::{
    CustomCatalogPort, DocumentDraft, DocumentStatusTransition, DocumentStorePort,
    DomainTxManagerPort, SettingsStorePort,
};
use aifina_sdk_testing::{ComplianceSuitePorts, run_domain_ports_compliance_suite};
use aifina_sdk_workflow::DocumentStatus;
use aifina_store_sqlite::sdk_adapters::metadata_ddl::{
    SDK_METADATA_DDL_SCHEMA_SQL, sdk_object_create, sdk_object_delete, sdk_object_patch,
};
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
    let outbox_host = Arc::clone(&host);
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
        outbox_count: Arc::new(move |tctx| {
            let h = Arc::clone(&outbox_host);
            let oid = tctx.org_id.as_str().to_owned();
            Box::pin(async move {
                h.with_reader(move |conn| {
                    let count: i64 = conn
                        .query_row(
                            "SELECT COUNT(*) FROM sdk_outbox WHERE org_id = ?1",
                            rusqlite::params![oid],
                            |r| r.get(0),
                        )
                        .map_err(|e| {
                            aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(
                                e.to_string(),
                            )
                        })?;
                    u64::try_from(count).map_err(|_| {
                        aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(
                            "negative outbox count".to_owned(),
                        )
                    })
                })
                .await
                .map_err(|e| {
                    aifina_core::ProblemDetails::from_code("aifina.db.error", e.to_string())
                        .with_status(500)
                })
            })
        }),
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
    let missing = SqliteSdkAdapterBundle::attach_existing(Arc::clone(&host))
        .await
        .err()
        .ok_or("empty SDK database accepted")?;
    assert_eq!(
        (missing.status, missing.code.as_str()),
        (503, "aifina.storage.schema_missing")
    );
    let bundle = SqliteSdkAdapterBundle::from_host(Arc::clone(&host))?;
    assert!(bundle.is_persistent());
    bundle.verify_schema_ready().await?;
    host.exec_init_batch_sync(SDK_METADATA_DDL_SCHEMA_SQL)?;
    let a = ctx(1);
    let b = ctx(2);

    // 1. Full shared Compliance Test Suite (hierarchy/owner, RLS/org isolation, GL balance/reversal,
    //    ForbidNegative, slice_last/slice_first, calc register, settings CAS, derivations, outbox,
    //    and atomic mid-tx ROLLBACK).
    let ports = compliance_ports(Arc::clone(&host), a.clone(), b.clone());
    run_domain_ports_compliance_suite(&ports).await?;
    assert_sqlite_document_cas_and_race(&host, &a, &b).await?;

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

    bundle
        .close_period_with_hooks(&a, "2031-02", true, None, &[])
        .await?;
    sdk_posting::check_posting_guards(&ports).await?;

    // 3. REAL RESTART SURVIVAL: drop everything and reopen the encrypted disk DB file!
    drop(ports);
    drop(outbox);
    drop(inbox);
    drop(sched);
    drop(bundle);
    drop(host);

    let host2 = Arc::new(SqliteLifecycleHost::open_read_only(
        &db_path,
        &dek,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        1,
    )?);
    let bundle2 = SqliteSdkAdapterBundle::attach_existing(Arc::clone(&host2)).await?;
    assert!(bundle2.is_persistent());
    let cats2 = SqliteCustomCatalogStore::new(Arc::clone(&host2));
    let sets2 = SqliteSettingsStore::new(Arc::clone(&host2));
    let docs2 = SqliteDocumentStore::new(Arc::clone(&host2));
    let child_id = CatalogEntryId::from_parts(1_700_000_000_000, 0, 102);
    let aborted_create_id = DocumentId::from_parts(1_700_000_000_000, 0, 298);
    let aborted_post_id = DocumentId::from_parts(1_700_000_000_000, 0, 299);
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
        aifina_sdk_domain::DocumentStorePort::get_document(&docs2, &a, &aborted_create_id)
            .await?
            .is_none(),
        "rolled-back created document (10A) must NOT appear after restart"
    );
    let doc_10b = aifina_sdk_domain::DocumentStorePort::get_document(&docs2, &a, &aborted_post_id)
        .await?
        .ok_or("pre-committed Validated v2 document (10B) must survive restart")?;
    assert_eq!(doc_10b.status, DocumentStatus::Validated);
    assert_eq!(doc_10b.version, 2);
    let _ = (CurrencyCode::USD, BusinessDate::new(2026, 1, 1)?);
    Ok(())
}

async fn assert_sqlite_document_cas_and_race(
    host: &Arc<SqliteLifecycleHost>,
    a: &TenantCtx,
    b: &TenantCtx,
) -> Result<(), Box<dyn std::error::Error>> {
    let docs_1 = SqliteDocumentStore::new(Arc::clone(host));
    let docs_2 = SqliteDocumentStore::new(Arc::clone(host));
    let doc_id = DocumentId::generate();
    let created = docs_1
        .save_draft(
            a,
            DocumentDraft {
                id: Some(doc_id.clone()),
                expected_version: None,
                doc_kind: "cas.order".to_owned(),
                economic_date: BusinessDate::new(2026, 4, 1)?,
                party_id: None,
                currency: CurrencyCode::RUB,
                total: aifina_core::Money::new(10_000, CurrencyCode::RUB)?,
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
        host,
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

    let del_posted = sdk_object_delete(host, a, "cas.order", doc_id.as_str(), true, 3)
        .await
        .err()
        .ok_or("DELETE on Posted must fail")?;
    assert_eq!(del_posted.status, 409);
    assert_eq!(del_posted.code.as_str(), "aifina.documents.immutable");

    // Draft metadata CAS: missing version -> 400, stale -> 409, cross-org -> 404/false, valid PATCH/DELETE.
    let draft_rec = sdk_object_create(
        host,
        a,
        "cas.order",
        true,
        &json!({ "economicDate": "2026-04-02", "fields": { "note": "v1" }, "lines": [] }),
    )
    .await?;
    assert_eq!(draft_rec.version, 1);
    assert_eq!(
        sdk_object_patch(
            host,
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
            host,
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
        !sdk_object_delete(host, b, "cas.order", &draft_rec.id, true, 1).await?,
        "cross-org DELETE must not affect Org A draft"
    );
    let patched = sdk_object_patch(
        host,
        a,
        "cas.order",
        &draft_rec.id,
        true,
        &json!({ "expectedVersion": 1, "fields": { "note": "v2" } }),
    )
    .await?;
    assert_eq!(patched.version, 2);
    assert_eq!(
        sdk_object_delete(host, a, "cas.order", &draft_rec.id, true, 1)
            .await
            .err()
            .ok_or("stale DELETE")?
            .status,
        409
    );
    assert!(sdk_object_delete(host, a, "cas.order", &draft_rec.id, true, 2).await?);
    assert!(!sdk_object_delete(host, a, "cas.order", &draft_rec.id, true, 2).await?);

    // Regression: save_draft (no aux rows) -> sdk_object_patch upserts search & version rows.
    let raw_id = DocumentId::generate();
    docs_1
        .save_draft(
            a,
            DocumentDraft {
                id: Some(raw_id.clone()),
                expected_version: None,
                doc_kind: "cas.order".to_owned(),
                economic_date: BusinessDate::new(2026, 4, 3)?,
                party_id: None,
                currency: CurrencyCode::RUB,
                total: aifina_core::Money::new(500, CurrencyCode::RUB)?,
                required_capability: None,
                header: json!({ "note": "init" }),
                lines: vec![],
            },
        )
        .await?;
    let raw_patched = sdk_object_patch(
        host,
        a,
        "cas.order",
        raw_id.as_str(),
        true,
        &json!({ "expectedVersion": 1, "title": "SearchableDraft", "fields": { "note": "v2" } }),
    )
    .await?;
    assert_eq!(raw_patched.version, 2);
    let lookup = aifina_store_sqlite::sdk_adapters::metadata_ddl::sdk_object_lookup(
        host,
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
    let wrong_kind = SqliteDomainTxManager::new(Arc::clone(host))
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
