//! Durable relay, scheduled job and webhook checks on the routed replicas.
#![forbid(unsafe_code)]

use super::*;
use aifina_core::{
    EventEnvelope, FencingToken, OutcomeState, ProblemDetails, TenantCtx, TrustTier,
};
use aifina_ports::BoxFuture;
use aifina_sdk::AifinaModuleBuilder;
use aifina_sdk::aifina_sdk_domain::{InboundWebhookHandler, InboundWebhookRequest};
use aifina_sdk::aifina_sdk_workflow::{
    JobExecutionReceipt, JobSchedule, ScheduledJobHandler, ScheduledJobSpec,
};
use aifina_sdk::erp_sdk_ports::{EventSubscriber, InboxClaimVerdict, InboxPort};
use aifina_store_pg::sdk_adapters::PgDurableOutbox;
use erp_sdk_runtime::DurableOutboxPort;
use hmac::{Hmac, Mac};
use outbox_relay_worker::{build_production_relay_workers, parse_and_verify_pg_relay_pools};
use scheduled_jobs_worker::{ScheduledJobsWorker, register_host_jobs};
use sha2::Digest;
use std::sync::atomic::{AtomicBool, AtomicUsize};

struct PostedListener {
    received: Arc<AtomicUsize>,
    patterns: Vec<String>,
}

impl EventSubscriber for PostedListener {
    fn subscriber_id(&self) -> &str {
        "vendor.claims.posted_listener"
    }

    fn topic_patterns(&self) -> &[String] {
        &self.patterns
    }

    fn on_event<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _event: &'a EventEnvelope,
    ) -> BoxFuture<'a, std::result::Result<(), ProblemDetails>> {
        self.received.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

pub(super) async fn verify_relay(
    pod: &Pod,
    a: &BearerSession,
    b: &BearerSession,
    id: &str,
    replica: &Replica,
) -> Result {
    let app = pod.pool().await?;
    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(&tenant(b), 1, false)?;
    let mut tx = begin_read_tx(&app, &prologue).await?;
    let forced: bool = sqlx::query_scalar(
        "SELECT count(*)=2 AND bool_and(relrowsecurity AND relforcerowsecurity)
         FROM pg_class WHERE oid IN ('sdk_outbox'::regclass, 'sdk_documents'::regclass)",
    )
    .fetch_one(tx.conn())
    .await?;
    assert!(forced);
    let visible: i64 = sqlx::query_scalar("SELECT count(*) FROM sdk_outbox WHERE org_id=$1")
        .bind(a.org_id.as_str())
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(visible, 0);
    tx.commit().await?;

    sqlx::raw_sql(
        "CREATE ROLE sdk_delivery LOGIN PASSWORD 'delivery_test' NOBYPASSRLS NOSUPERUSER;
                   GRANT aifina_sdk_outbox_relay TO sdk_delivery;",
    )
    .execute(&pod.admin)
    .await?;
    let relay = PgPool::connect(&pod.db.dsn("sdk_delivery", "delivery_test")).await?;
    let inherits_app: bool =
        sqlx::query_scalar("SELECT pg_has_role(current_user, 'axioma_app', 'MEMBER')")
            .fetch_one(&relay)
            .await?;
    assert!(!inherits_app);
    let events = PgDurableOutbox::new(relay.clone())
        .claim_batch("delivery", 1000, 1000, 10)
        .await?;
    let posted = events
        .iter()
        .find(|row| {
            row.org_id == a.org_id.as_str()
                && row.event.meta.event_type == "aifina.document.posted"
                && row.event.payload["documentId"] == id
        })
        .ok_or("posted event missing")?;
    let owner: String = sqlx::query_scalar(
        "SELECT lease_owner FROM sdk_outbox WHERE outbox_id=$1 AND status='claimed'",
    )
    .bind(&posted.outbox_id)
    .fetch_one(&relay)
    .await?;
    assert_eq!(owner, "delivery");
    let err = sqlx::query("SELECT * FROM sdk_documents")
        .execute(&relay)
        .await
        .err()
        .ok_or("relay read documents")?;
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("42501")
    );
    let bundle = replica
        .state
        .sdk_runtime
        .pg_domain_bundle()
        .ok_or("no PG binding")?;
    assert!(bundle.backend().single_pool().is_none());
    let router = replica
        .state
        .placement_router
        .as_ref()
        .ok_or("missing router")?;
    let missing_err = parse_and_verify_pg_relay_pools(None, router)
        .await
        .err()
        .ok_or("accepted missing relay URLs")?;
    assert_eq!(missing_err.code, "aifina.storage.outbox_relay_unconfigured");
    let invalid_err = parse_and_verify_pg_relay_pools(Some("http://bad"), router)
        .await
        .err()
        .ok_or("accepted invalid relay URL")?;
    assert_eq!(invalid_err.code, "aifina.storage.outbox_relay_unconfigured");
    sqlx::raw_sql(
        "CREATE ROLE sdk_delivery_mixed LOGIN PASSWORD 'mixed_test' NOBYPASSRLS NOSUPERUSER;
         GRANT aifina_sdk_outbox_relay, aifina_app TO sdk_delivery_mixed;",
    )
    .execute(&pod.admin)
    .await?;
    let mixed_dsn = pod.db.dsn("sdk_delivery_mixed", "mixed_test");
    let mixed_err = parse_and_verify_pg_relay_pools(Some(&mixed_dsn), router)
        .await
        .err()
        .ok_or("accepted relay login inheriting aifina_app")?;
    assert_eq!(mixed_err.code, "aifina.storage.outbox_relay_unconfigured");
    replica.state.sdk_runtime.set_relay_coverage_required(true);
    replica.state.sdk_runtime.set_relay_coverage_ready(false);
    assert_eq!(
        replica.ready(503).await?["code"],
        "aifina.storage.outbox_relay_unconfigured"
    );
    let relay_dsn = pod.db.dsn("sdk_delivery", "delivery_test");
    let verified_pools = parse_and_verify_pg_relay_pools(Some(&relay_dsn), router).await?;
    assert_eq!(verified_pools.len(), 1);
    replica.state.sdk_runtime.set_relay_coverage_ready(true);
    replica.ready(200).await?;
    let received = Arc::new(AtomicUsize::new(0));
    let listener_mod = AifinaModuleBuilder::new("vendor.claims.listener", "1.0.0")
        .name("Claims event listener")
        .trust_tier(TrustTier::Verified)
        .on_event(Arc::new(PostedListener {
            received: Arc::clone(&received),
            patterns: vec!["aifina.document.posted".to_owned()],
        }))
        .build()?;
    replica
        .state
        .sdk_runtime
        .register_and_boot_aifina_module(Arc::new(listener_mod))?;
    let (workers, dispatcher) = build_production_relay_workers(&replica.state, verified_pools)?;
    assert_eq!(workers.len(), 1);
    let worker = &workers[0];
    // The first claim expired before acknowledgement. Deliver through the host EventBus
    // so registered SDK subscribers receive it, then verify redelivery deduplicates.
    let first = worker.run_once(dispatcher.as_ref(), 2_001).await?;
    assert_eq!(first.dispatched, events.len());
    assert_eq!(first.deduplicated, 0);
    assert_eq!(received.load(Ordering::SeqCst), 1);
    let result = sqlx::query(
        "UPDATE sdk_outbox SET status='pending' WHERE outbox_id=$1 AND status='dispatched'",
    )
    .bind(&posted.outbox_id)
    .execute(&relay)
    .await?;
    assert_eq!(result.rows_affected(), 1);
    let replay = worker.run_once(dispatcher.as_ref(), 2_002).await?;
    assert_eq!((replay.dispatched, replay.deduplicated), (1, 1));
    assert_eq!(received.load(Ordering::SeqCst), 1);
    replica.state.sdk_runtime.set_relay_coverage_required(false);
    Ok(())
}

struct DeliveryHandler {
    fail_once: Arc<AtomicBool>,
}

impl InboundWebhookHandler for DeliveryHandler {
    fn module_id(&self) -> &str {
        "vendor.claims"
    }

    fn hook_key(&self) -> &str {
        "received"
    }

    fn handle<'a>(
        &'a self,
        _: &'a TenantCtx,
        request: &'a InboundWebhookRequest,
    ) -> BoxFuture<'a, std::result::Result<Value, ProblemDetails>> {
        let fail = self.fail_once.swap(false, Ordering::SeqCst);
        Box::pin(async move {
            if fail {
                return Err(ProblemDetails::from_code(
                    "vendor.claims.temporary_failure",
                    "simulated webhook handler outage",
                )
                .with_status(500));
            }
            Ok(json!({"accepted": request.delivery_id}))
        })
    }
}

pub(super) async fn webhook_redelivery(
    writer: &Replica,
    reader: &Replica,
    user: &BearerSession,
) -> Result {
    let secret = b"claims-webhook-delivery-test-secret";
    let body = canonicalize_jcs_bytes(&json!({"event": "claim.received"}))?;
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret).map_err(|_| "invalid test key")?;
    mac.update(&body);
    let signature = hex::encode(mac.finalize().into_bytes());
    let fail_once = Arc::new(AtomicBool::new(true));
    for replica in [writer, reader] {
        let module = AifinaModuleBuilder::new("vendor.claims", "1.0.0")
            .name("Claims delivery")
            .trust_tier(TrustTier::Verified)
            .inbound_webhook(Arc::new(DeliveryHandler {
                fail_once: Arc::clone(&fail_once),
            }))
            .build()?;
        let runtime = &replica.state.sdk_runtime;
        runtime.register_and_boot_aifina_module(Arc::new(module))?;
        runtime.set_webhook_secret("vendor.claims", "received", secret.to_vec());
    }
    async fn send(
        replica: &Replica,
        org_id: &str,
        body: &[u8],
        signature: &str,
        key: &str,
        delivery_id: &str,
    ) -> Result<(axum::http::StatusCode, Value, axum::http::HeaderMap)> {
        let request = Request::post("/api/v1/sdk/webhooks/vendor.claims/received")
            .header(header::AUTHORIZATION, format!("Bearer {}", replica.jwt))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-aifina-org-id", org_id)
            .header("idempotency-key", key)
            .header("x-aifina-webhook-signature", signature)
            .header("x-aifina-delivery-id", delivery_id)
            .body(Body::from(body.to_vec()))?;
        send_json(&replica.app, request).await
    }
    // Attempt 1 fails on replica 1 -> both durable inbox claim AND HTTP TX1 lease are released
    // so an immediate same-key retry on replica 2 succeeds without waiting for lease expiry.
    let (st1, err1, _) = send(
        writer,
        user.org_id.as_str(),
        &body,
        &signature,
        "claims-http-delivery-retry-01",
        "claim-delivery-1",
    )
    .await?;
    assert_eq!(st1.as_u16(), 500, "{err1}");
    assert_eq!(err1["code"], "vendor.claims.temporary_failure");

    let (st2, ok2, _) = send(
        reader,
        user.org_id.as_str(),
        &body,
        &signature,
        "claims-http-delivery-retry-01",
        "claim-delivery-1",
    )
    .await?;
    assert_eq!(st2.as_u16(), 200, "{ok2}");
    assert_eq!(ok2["deduplicated"], false);
    assert_eq!(ok2["response"]["accepted"], "claim-delivery-1");

    let (st3, dup3, _) = send(
        reader,
        user.org_id.as_str(),
        &body,
        &signature,
        "claims-http-delivery-dup-003",
        "claim-delivery-1",
    )
    .await?;
    assert_eq!(st3.as_u16(), 200, "{dup3}");
    assert_eq!(dup3["deduplicated"], true);

    // An incomplete (in-progress) inbox claim must return 409, not 200 deduplicated.
    let ctx = tenant(user);
    let sha = hex::encode(sha2::Sha256::digest(&body));
    let event_id = aifina_core::EventId::generate();
    let verdict = InboxPort::claim_once(
        reader.state.sdk_runtime.inbox.as_ref(),
        &ctx,
        "webhook:vendor.claims:received",
        "claim-delivery-inflight",
        &event_id,
        &sha,
    )
    .await?;
    assert_eq!(verdict, InboxClaimVerdict::Admitted);
    let (st4, inflight, _) = send(
        reader,
        user.org_id.as_str(),
        &body,
        &signature,
        "claims-http-delivery-busy-04",
        "claim-delivery-inflight",
    )
    .await?;
    assert_eq!(st4.as_u16(), 409, "{inflight}");
    assert_eq!(inflight["code"], "aifina.idempotency.command_in_progress");
    Ok(())
}

struct ClaimsJob(ScheduledJobSpec);

impl ScheduledJobHandler for ClaimsJob {
    fn spec(&self) -> &ScheduledJobSpec {
        &self.0
    }

    fn execute<'a>(
        &'a self,
        _: &'a TenantCtx,
        key: &'a str,
        _: &'a FencingToken,
        _: Value,
    ) -> BoxFuture<'a, std::result::Result<JobExecutionReceipt, ProblemDetails>> {
        Box::pin(async move {
            Ok(JobExecutionReceipt {
                job_key: self.0.job_key.clone(),
                idempotency_key: key.to_owned(),
                outcome: OutcomeState::Confirmed,
                summary: "Claims checked".into(),
            })
        })
    }
}

pub(super) async fn register_jobs(replica: &Replica, pods: [&Pod; 2]) -> Result {
    let runtime = &replica.state.sdk_runtime;
    let job_key = "claims.review";
    let module = AifinaModuleBuilder::new("vendor.claims", "1.0.0")
        .name("Claims review")
        .trust_tier(TrustTier::Verified)
        .scheduled_job(Arc::new(ClaimsJob(ScheduledJobSpec {
            job_key: job_key.into(),
            title: "Review claims".into(),
            schedule: JobSchedule::IntervalSecs(60),
            retry_policy: Default::default(),
            required_ability: None,
            payload_schema_ref: None,
        })))
        .build()?;
    runtime.register_and_boot_aifina_module(Arc::new(module))?;
    let empty = PgSdkAdapterBundle::from_placement_router(
        Arc::new(PlacementRouter::new_empty()),
        Arc::new(PerOrgTokenBucket::new()),
    );
    let error = register_host_jobs(&ScheduledJobsWorker::new(empty.scheduler()), &runtime.host)
        .await
        .err()
        .ok_or("accepted an empty pod registry")?;
    assert_eq!(error.status, 503);
    assert_eq!(error.code, "aifina.storage.uninitialized");
    let bundle = runtime.pg_domain_bundle().ok_or("missing PG binding")?;
    let worker = ScheduledJobsWorker::new(bundle.scheduler());
    let count = register_host_jobs(&worker, &runtime.host).await?;
    assert!(count > 0);
    assert_eq!(count, runtime.host.scheduled_jobs().len());
    for pod in pods {
        let interval: i64 =
            sqlx::query_scalar("SELECT interval_secs FROM sdk_scheduled_jobs WHERE job_key=$1")
                .bind(job_key)
                .fetch_one(&pod.admin)
                .await?;
        assert_eq!(interval, 60);
    }
    Ok(())
}
