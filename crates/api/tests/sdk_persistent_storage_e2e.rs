//! SDK persistence across independent HTTP replicas, routed pods and encrypted local restarts.
#![forbid(unsafe_code)]

// Exercise the production workers without introducing an API -> server dependency.
#[path = "../../server/src/workers/outbox_relay_worker.rs"]
pub mod outbox_relay_worker;
#[path = "support/pg_database.rs"]
mod pg_database;
#[path = "sdk_persistent_storage_e2e/receipts.rs"]
mod receipts;
#[path = "../../server/src/workers/scheduled_jobs_worker.rs"]
pub mod scheduled_jobs_worker;
#[path = "sdk_persistent_storage_e2e/schema.rs"]
mod schema;
#[path = "support/sdk_claim.rs"]
mod sdk_claim;
#[path = "sdk_persistent_storage_e2e/transfer.rs"]
mod transfer;
#[path = "sdk_persistent_storage_e2e/workers.rs"]
mod workers;

use std::sync::{Arc, atomic::Ordering};

use aifina_api::sdk_host::{ApiSdkRuntime, SdkDomainStoreMode};
use aifina_api::{ApiState, BearerSession, build_router};
use aifina_core::{BusinessDate, OrgId, canonicalize_jcs_bytes};
use aifina_store_pg::sdk_adapters::PgSdkAdapterBundle;
use aifina_store_pg::{
    ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL, ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
    ORG_LOCAL_EPOCH_COORDINATOR_HELPERS_DDL_SQL, PerOrgTokenBucket, PgCommandBus, PgSemanticQuery,
    PlacementFreezeState, PlacementRouter, PodRoute, PodTierKind, TenantPrologueCtx, begin_read_tx,
    metadata_database::seed_pg_org_and_accounts,
};
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile::Desktop, SqliteLifecycleHost as Host, SyncProfile::Normal,
};
use axum::body::Body;
use axum::http::{Request, header};
use pg_database::TestDatabase;
use sdk_claim::{build_ext_module, check_balances, make_jwt, send_json, session_for, tenant};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
// Schema upgrade tests change the app roles shared by all databases on this server.
static SDK_CLUSTER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const CREATE: &str = "/api/v1/sdk/objects/ext.goods_claim";

struct Replica {
    state: Arc<ApiState>,
    app: axum::Router,
    jwt: String,
}

impl Replica {
    fn open(state: ApiState, user: &BearerSession) -> Result<Self> {
        state
            .sdk_runtime
            .register_and_boot_aifina_module(build_ext_module()?)?;
        let jwt = make_jwt(&state, user);
        let state = Arc::new(state);
        let app = build_router(state.clone());
        Ok(Self { state, app, jwt })
    }

    async fn get(&self, path: &str, jwt: &str, expected: u16) -> Result<Value> {
        let req = Request::get(path)
            .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
            .body(Body::empty())?;
        let (status, data, _) = send_json(&self.app, req).await?;
        assert_eq!(status.as_u16(), expected, "GET {path}: {data}");
        Ok(data)
    }

    async fn write(
        &self,
        path: &str,
        key: &str,
        data: Value,
        expected: u16,
        replay: bool,
    ) -> Result<Value> {
        let req = Request::post(path)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.jwt))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", key)
            .body(Body::from(canonicalize_jcs_bytes(&data)?))?;
        let (status, body, headers) = send_json(&self.app, req).await?;
        assert_eq!(status.as_u16(), expected, "POST {path}: {body}");
        if replay && status.is_client_error() {
            assert_eq!(
                headers[header::CONTENT_TYPE],
                aifina_api::wire::PROBLEM_JSON_CONTENT_TYPE
            );
        }
        if !replay
            && self.state.placement_router.is_some()
            && (status.is_success() || expected == 409)
        {
            assert!(!headers["x-wal-lsn"].is_empty());
        }
        if replay || status.is_success() {
            assert_eq!(
                headers["x-idempotency-replayed"],
                if replay { "true" } else { "false" }
            );
        }
        Ok(body)
    }

    async fn create(&self, key: &str) -> Result<String> {
        let draft = json!({
            "economicDate":"2026-06-01", "fields":{"vendor":"ACME"},
            "lines":[{"sku":"SKU-1","qty":"1000000","amount":{"minor":"50000","currency":"RUB"}}]
        });
        let receipt = self.write(CREATE, key, draft, 201, false).await?;
        assert_eq!(receipt["data"]["version"], 1);
        Ok(receipt["data"]["id"]
            .as_str()
            .ok_or("missing id")?
            .to_owned())
    }

    async fn post(&self) -> Result<(String, Value)> {
        let id = self.create("sdk-persist-claim-create-0001").await?;
        let base = format!("/api/v1/sdk/documents/ext.goods_claim/{id}");
        let draft = json!({"expectedVersion":1});
        let validate = format!("{base}/validate");
        let validated = self
            .write(
                &validate,
                "sdk-persist-claim-validate-01",
                draft.clone(),
                200,
                false,
            )
            .await?;
        assert_eq!(validated["data"]["version"], 2);
        assert_eq!(validated["data"]["status"], "validated");
        let post = format!("{base}/post");
        let stale = self
            .write(&post, "sdk-persist-claim-stale-00001", draft, 409, false)
            .await?;
        assert_eq!(stale["code"], "aifina.concurrency.version_conflict");
        let validated = json!({"expectedVersion":2});
        let receipt = self
            .write(
                &post,
                "sdk-persist-claim-post-000001",
                validated,
                200,
                false,
            )
            .await?;
        assert!(receipt["data"]["journalEntryId"].is_string());
        assert_eq!(receipt["data"]["accumulationDeltaCount"], 1);
        Ok((id, receipt))
    }

    async fn posted(&self, id: &str) -> Result {
        let doc = self.get(&format!("{CREATE}/{id}"), &self.jwt, 200).await?;
        assert_eq!(doc["id"], id);
        assert_eq!(doc["status"], "posted");
        assert_eq!(doc["version"], 3);
        assert_eq!(doc["fields"]["vendor"], "ACME");
        Ok(())
    }

    async fn restored(&self, user: &BearerSession, id: &str) -> Result {
        self.posted(id).await?;
        check_balances(
            &self.state,
            &tenant(user),
            BusinessDate::parse("2026-06-01")?,
            50_000,
            1_000_000,
        )
        .await
    }

    async fn ready(&self, expected: u16) -> Result<Value> {
        let body = self.get("/readyz", &self.jwt, expected).await?;
        assert_eq!(self.state.is_ready(), expected == 200);
        Ok(body)
    }
}

struct Pod {
    name: &'static str,
    db: TestDatabase,
    admin: PgPool,
}

impl Pod {
    async fn new(name: &'static str, users: &[&BearerSession]) -> Result<Self> {
        let (db, admin) = TestDatabase::create(name, false).await?;
        for sql in [
            ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
            ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
            ORG_LOCAL_EPOCH_COORDINATOR_HELPERS_DDL_SQL,
        ] {
            sqlx::raw_sql(sql).execute(&admin).await?;
        }
        for user in users {
            seed_pg_org_and_accounts(
                &admin,
                user.tenant_id.as_str(),
                user.org_id.as_str(),
                1,
                "ACTIVE",
                false,
            )
            .await?;
        }
        Ok(Self { name, db, admin })
    }

    async fn pool(&self) -> Result<PgPool> {
        let pool = PgPool::connect(&self.db.dsn("aifina_runtime", "aifina_rt_pw")).await?;
        let app: bool = sqlx::query_scalar(
            "SELECT pg_has_role(current_user, 'axioma_app', 'USAGE') AND NOT rolbypassrls
               AND NOT rolsuper FROM pg_roles WHERE rolname=current_user",
        )
        .fetch_one(&pool)
        .await?;
        assert!(app);
        Ok(pool)
    }

    async fn documents(&self) -> Result<Vec<(String, String)>> {
        // Inspect physical placement as admin so RLS cannot hide a misrouted write.
        Ok(
            sqlx::query_as("SELECT org_id, document_id FROM sdk_documents ORDER BY document_id")
                .fetch_all(&self.admin)
                .await?,
        )
    }
}

async fn pg_state(placements: &[(&BearerSession, &Pod)]) -> Result<ApiState> {
    let router = Arc::new(PlacementRouter::new_empty());
    let admission = Arc::new(PerOrgTokenBucket::new());
    for (user, pod) in placements {
        let pool = match router.rw_pool_for_pod(pod.name) {
            Some(pool) => pool,
            None => {
                let pool = pod.pool().await?;
                router.register_pod_pools(pod.name, pool.clone(), pool.clone());
                pool
            }
        };
        router.seed_l1_route(PodRoute {
            org_id: user.org_id.to_string(),
            pod_id: pod.name.into(),
            db_name: pod.name.into(),
            tier_kind: PodTierKind::SharedPod,
            placement_epoch: sqlx::query_scalar(
                "SELECT placement_epoch FROM core_organization WHERE id=$1",
            )
            .bind(user.org_id.as_str())
            .fetch_one(&pod.admin)
            .await?,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: pool.clone(),
            ro_pool: pool,
        });
    }
    let bus = PgCommandBus::new(router.clone(), admission.clone());
    let query = PgSemanticQuery::new(router.clone());
    Ok(ApiState::with_pg_components(
        Default::default(),
        router,
        admission,
        Arc::new(bus),
        Arc::new(query),
        CancellationToken::new(),
    ))
}

fn unconfigured(mut state: ApiState, user: &BearerSession) -> Result<Replica> {
    state.sdk_runtime = Arc::new(ApiSdkRuntime::build_with_options(
        state.authz.clone(),
        Arc::new(|| 1_800_000_000),
        state.ws_hub.clone(),
        state.custody.clone(),
        state.pii_vault.clone(),
        Default::default(),
        &state.config.sdk_composition,
        SdkDomainStoreMode::Unconfigured,
    )?);
    Replica::open(state, user)
}

#[tokio::test]
async fn standalone_without_storage_is_not_ready() -> Result {
    let user = session_for(OrgId::generate(), 1, 1);
    let replica = unconfigured(ApiState::new(Default::default(), Default::default()), &user)?;
    assert!(replica.state.placement_router.is_none());
    assert_eq!(
        replica.ready(503).await?["code"],
        "aifina.storage.uninitialized"
    );
    Ok(())
}

async fn unavailable(pod: &Pod, user: &BearerSession) -> Result {
    let replica = unconfigured(pg_state(&[(user, pod)]).await?, user)?;
    let problem = replica.ready(503).await?;
    assert_eq!(problem["code"], "aifina.storage.uninitialized");
    assert_eq!(
        problem["detail"],
        "persistent SDK storage bundle not attached"
    );
    let draft = json!({"economicDate":"2026-06-01"});
    let err = replica
        .write(
            CREATE,
            "sdk-persist-no-store-00000001",
            draft.clone(),
            503,
            false,
        )
        .await?;
    assert_eq!(err["code"], "aifina.storage.uninitialized");
    let status: String = sqlx::query_scalar(
        "SELECT status FROM cmd_receipt WHERE org_id=$1 AND idempotency_key='sdk-persist-no-store-00000001'",
    )
    .bind(user.org_id.as_str())
    .fetch_one(&pod.admin)
    .await?;
    assert_eq!(status, "AMBIGUOUS");

    let state = pg_state(&[(user, pod)]).await?;
    let pool = state
        .placement_router
        .as_ref()
        .and_then(|r| r.rw_pool_for_pod(pod.name))
        .ok_or("no pool")?;
    let replica = Replica::open(state, user)?;
    replica.ready(200).await?;
    pool.close().await;
    assert_eq!(
        replica.ready(503).await?["code"],
        "aifina.infra.upstream_unavailable"
    );
    assert!(!replica.state.sdk_runtime.is_schema_verified());
    replica
        .write(CREATE, "sdk-persist-offline-000000001", draft, 503, false)
        .await?;
    assert!(replica.state.sdk_runtime.sqlite_domain_bundle().is_none());
    Ok(())
}

#[tokio::test]
async fn postgres_replicas_routing_isolation_and_readiness() -> Result {
    let _cluster = SDK_CLUSTER.lock().await;
    let a = session_for(OrgId::generate(), 1, 1);
    let b = session_for(OrgId::generate(), 2, 1);
    let first = Pod::new("claims", &[&a, &b]).await?;
    let shared = [(&a, &first), (&b, &first)];
    let writer = Replica::open(pg_state(&shared).await?, &a)?;
    assert!(!writer.state.is_ready());
    assert!(writer.state.sdk_runtime.sqlite_domain_bundle().is_none());
    let problem = writer.ready(503).await?;
    assert_eq!(problem["code"], "aifina.storage.schema_missing");
    assert!(
        problem["detail"]
            .as_str()
            .is_some_and(|s| s.contains("0018"))
    );
    schema::upgrade_as_migrator(&first, &writer, &a).await?;
    writer.ready(200).await?;
    let reader = Replica::open(pg_state(&shared).await?, &a)?;
    reader.ready(200).await?;
    let (id, receipt) = writer.post().await?;
    schema::reject_incomplete_snapshot(&first, &a).await?;
    reader.posted(&id).await?;
    let jwt_b = make_jwt(&reader.state, &b);
    reader.get(&format!("{CREATE}/{id}"), &jwt_b, 404).await?;
    let post = format!("/api/v1/sdk/documents/ext.goods_claim/{id}/post");
    let draft = json!({"expectedVersion":1});
    let stale = reader
        .write(&post, "sdk-persist-claim-stale-00001", draft, 409, true)
        .await?;
    assert_eq!(stale["code"], "aifina.concurrency.version_conflict");
    workers::webhook_redelivery(&writer, &reader, &a).await?;
    receipts::scope_mismatch(&reader, &a, &post).await?;
    drop((writer, reader));

    let restarted = Replica::open(pg_state(&shared).await?, &a)?;
    restarted.ready(200).await?;
    restarted.restored(&a, &id).await?;
    let replay = restarted
        .write(
            &post,
            "sdk-persist-claim-post-000001",
            json!({"expectedVersion":2}),
            200,
            true,
        )
        .await?;
    assert_eq!(replay, receipt);
    let journal: String = sqlx::query_scalar(
        "SELECT journal_entry_id FROM sdk_journal_entries WHERE source_document_id=$1",
    )
    .bind(&id)
    .fetch_one(&first.admin)
    .await?;
    assert_eq!(receipt["data"]["journalEntryId"], journal);
    workers::verify_relay(&first, &a, &b, &id, &restarted).await?;
    receipts::cancel_after_begin_commit(&restarted, &first, &a).await?;
    let fls_id = receipts::line_fls_redaction(&restarted, &a).await?;
    unavailable(&first, &a).await?;

    let second = Pod::new("other_claims", &[&b]).await?;
    let mut split = Replica::open(pg_state(&[(&a, &first), (&b, &second)]).await?, &b)?;
    split.ready(503).await?;
    PgSdkAdapterBundle::apply_schema(&second.admin).await?;
    split.ready(200).await?;
    let split_router = split
        .state
        .placement_router
        .as_ref()
        .ok_or("missing split router")?;
    let first_only = first.db.dsn("sdk_delivery", "delivery_test");
    let uncovered =
        outbox_relay_worker::parse_and_verify_pg_relay_pools(Some(&first_only), split_router)
            .await
            .err()
            .ok_or("accepted relay pools missing second pod")?;
    assert_eq!(uncovered.code, "aifina.storage.outbox_relay_unconfigured");
    workers::register_jobs(&split, [&first, &second]).await?;
    let other = split.create("sdk-persist-on-split-00000001").await?;
    split.jwt = make_jwt(&split.state, &a);
    let local = split.create("sdk-persist-on-split-00000001").await?;
    let mut expected = vec![
        (a.org_id.to_string(), id),
        (a.org_id.to_string(), fls_id),
        (a.org_id.to_string(), local),
    ];
    expected.sort();
    assert_eq!(first.documents().await?, expected);
    assert_eq!(
        second.documents().await?,
        vec![(b.org_id.to_string(), other)]
    );
    Ok(())
}

#[tokio::test]
async fn encrypted_sqlite_reopens_without_a_writer() -> Result {
    let a = session_for(OrgId::generate(), 1, 1);
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("claims.db");
    let dek = Zeroizing::new([0x42; 32]);
    let host = Host::open(&file, &dek, Normal, Desktop, 1)?;
    let open = |host, ro| {
        ApiState::with_sqlite_host(
            Default::default(),
            Arc::new(host),
            ro,
            CancellationToken::new(),
        )
    };
    let state = open(host, false).await?;
    assert!(state.sdk_runtime.has_persistent_store() && state.sdk_runtime.is_schema_verified());
    let writer = Replica::open(state, &a)?;
    let (id, _) = writer.post().await?;
    drop(writer);
    assert!(!std::fs::read(&file)?.starts_with(b"SQLite format 3\0"));

    let host = Host::open_read_only(&file, &dek, Normal, Desktop, 1)?;
    let state = open(host, true).await?;
    state.verify_sdk_storage_ready().await?;
    let reader = Replica::open(state, &a)?;
    reader.restored(&a, &id).await?;
    reader
        .state
        .production_fail_closed
        .store(true, Ordering::Release);
    assert_eq!(
        reader.ready(503).await?["detail"],
        "verifying keys not loaded"
    );
    reader.state.set_ready(false);
    assert_eq!(
        reader.ready(503).await?["detail"],
        "server is shutting down or not ready"
    );
    Ok(())
}
