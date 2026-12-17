//! Signed attendance imports across populated upgrades, committed response loss and reopen.
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_api::{ApiConfig, ApiState, build_router, wire::WireSignatureInput};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{ActorKind, TenantCtx, canonicalize_jcs_bytes, canonicalize_jcs_string};
use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
use aifina_store_pg::{self as pg, PgPool, metadata_database as database};
use aifina_store_sqlite::{
    adapters::{self, sibling::attendance_fixtures::*},
    licensing::{self, SqliteEntitlementStore, SqliteLicensingConfig},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::{
    TestPg19,
    license::{signed_license_for_account, test_signing_key},
};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::{
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};
use tower::ServiceExt;
use tracing::instrument::WithSubscriber;

#[path = "attendance_restart/catalog.rs"]
mod catalog;
#[path = "support/journal_host.rs"]
#[expect(
    dead_code,
    reason = "Use placement only, with the archived attendance baseline"
)]
mod journal_host;
#[path = "attendance_restart/payout.rs"]
mod payout;
#[path = "attendance_restart/revisions.rs"]
mod revisions;

type Check<T = ()> = Result<T, Error>;
const DB: &str = "attendance";
const NOW: i64 = 1_796_000_000;
const INVALID: &str = "aifina.validation.invalid_payload";
const STALE: &str = "aifina.seams.attendance_stale_revision";
const OTHER: &str = "org_01J0000000000000000000000B";
const DIR: &str = "dir_00000000000000000000000006";

fn local(path: &Path, key: u8) -> Check<Arc<SqliteLifecycleHost>> {
    Ok(Arc::new(SqliteLifecycleHost::open(
        path,
        &[key; 32].into(),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        1,
    )?))
}
struct Server {
    runtime: PgPool,
    admin: PgPool,
}
impl Server {
    fn placement(&self) -> Check<Arc<pg::PlacementRouter>> {
        Ok(journal_host::placement(&self.runtime, &[&context()?]))
    }
    async fn tx(&self, c: &TenantCtx) -> Check<pg::TenantTx<'_>> {
        let p = pg::TenantPrologueCtx::from_tenant_ctx(
            c,
            1,
            &c.visible_direction_ids,
            c.read_sensitive,
            false,
        )?;
        Ok(pg::begin_write_tx(&self.runtime, &p).await?)
    }
}
struct Host {
    file: Arc<SqliteLifecycleHost>,
    server: Option<Server>,
}
impl Host {
    async fn scalar(&self, sql: &str) -> Check<i64> {
        if let Some(pg) = &self.server {
            let mut tx = pg.tx(&context()?).await?;
            Ok(sqlx::query_scalar(AssertSqlSafe(sql.to_string()))
                .fetch_one(tx.conn())
                .await?)
        } else {
            let sql = sql.to_owned();
            Ok(self
                .file
                .with_reader(move |db| {
                    count(db, &sql).map_err(|e| {
                        aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(
                            e.to_string(),
                        )
                    })
                })
                .await?)
        }
    }
    async fn expect(&self, sql: &str, n: i64) -> Check {
        assert_eq!(self.scalar(sql).await?, n, "{sql}");
        Ok(())
    }
    async fn fixture(&self, sql: &str) -> Check {
        if let Some(pg) = &self.server {
            let scope = pg::TenantPrologueCtx::from_verified_tenant_ctx(&context()?, 1, false)?;
            let mut tx = pg::begin_write_tx(&pg.admin, &scope).await?;
            sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
                .execute(tx.conn())
                .await?;
            tx.commit().await?;
        } else {
            let tx = self.file.begin_immediate_write().await?;
            tx.conn()?.execute_batch(sql)?;
            tx.commit()?;
        }
        Ok(())
    }
    async fn app(&self, dir: &str, activate: bool) -> Check<Router> {
        let mut state = ApiState::new(ApiConfig::default(), Default::default());
        let mut c = context()?;
        state.set_clock_override_epoch_secs(Some(NOW));
        state.authz.grant_role(
            UserRoleAssignment {
                id: "attendance".into(),
                org_id: c.org_id.clone(),
                user_id: ACTOR.into(),
                role_id: "builtin.payroll_specialist".into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "import".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
        state.authz.with_lock(|a| {
            a.direction_scopes
                .insert((ORG.into(), ACTOR.into()), vec![dir.into()]);
            Ok(())
        })?;
        let key = test_signing_key();
        let mut keys = aifina_licensing::TrustedKeyRing::empty();
        keys.insert("axioma-lic-ed25519-2026-q4", key.verifying_key());
        let config = json!({"payroll":{"key":STANDARD.encode(key.verifying_key().as_bytes()),"persona":"hr_payroll","actor_id":ACTOR,"tenant_id":c.tenant_id,"org_id":ORG}});
        let store = SqliteEntitlementStore::try_new(SqliteLicensingConfig {
            verifying_keys: keys.clone(),
            custom_schema_json: None,
            local_instance_id: None,
            local_hw_traits: None,
        })?;
        // Bind the same verified key before selecting the route. PG dispatch takes precedence.
        state.configure_attendance_sqlite(
            self.file.clone(),
            store.clone(),
            &canonicalize_jcs_bytes(&config)?,
        )?;
        c.actor_kind = ActorKind::Human;
        let license: Value = serde_json::from_str(&signed_license_for_account(
            &key,
            c.tenant_id.as_str(),
            1,
            "2029-12-31T23:59:59Z",
        )?)?;
        let raw = canonicalize_jcs_string(&license["envelope"])?;
        if let Some(pg) = &self.server {
            let router = pg.placement()?;
            let store = pg::PgEntitlementStore::try_new(
                router.clone(),
                None,
                pg::PgLicensingConfig {
                    verifying_keys: keys,
                    custom_schema_json: None,
                    local_instance_id: None,
                    local_hw_traits: None,
                },
            )?;
            if activate {
                store.activate_axlic_for_ctx(&c, &raw, NOW).await?;
            }
            state.placement_router = Some(router);
            state.entitlement_store = Some(Arc::new(store));
        } else if activate {
            let tx = self.file.begin_immediate_write().await?;
            store
                .activate_axlic_on_conn(tx.conn()?, &c, &raw, NOW)
                .map_err(|e| format!("{e:?}"))?;
            tx.commit()?;
        }
        Ok(build_router(Arc::new(state)))
    }
    async fn close(&self, month: &str, book: &str) -> Check {
        let mut c = context()?;
        c.actor_kind = ActorKind::Human;
        c.active_role_id = "owner".into();
        let mut call = aifina_testkit::period_scenario::close();
        call.body["periodDate"] = json!(month);
        call.body["bookCode"] = json!(book);
        let id = format!("close-{month}-{book}");
        if let Some(pg) = &self.server {
            let bus =
                pg::PgCommandBus::new(pg.placement()?, Arc::new(pg::PerOrgTokenBucket::new()));
            let bus = pg_session::SessionBus::new(bus, pg.placement()?)?;
            bus.dispatch(
                &c,
                CommandEnvelope {
                    command_key: call.key.into(),
                    idempotency_key: id,
                    payload: call.body,
                },
            )
            .await?;
        } else {
            let tx = self.file.begin_immediate_write().await?;
            adapters::metadata::dispatch(
                tx.conn()?,
                &c,
                call.key,
                &call.body,
                &id,
                NOW * 1000,
                false,
            )?;
            tx.commit()?;
        }
        Ok(())
    }
    async fn shutdown(self) -> Check {
        if let Some(pg) = self.server {
            pg.runtime.close().await;
            pg.admin.close().await;
        }
        self.file.suspend_or_shutdown(true).await?;
        Ok(())
    }
}

async fn request(app: &Router, body: &Value) -> Check<(u16, Value)> {
    const PATH: &str = "/api/v1/seams/attendance/batches";
    static NONCE: AtomicU64 = AtomicU64::new(1);
    let bytes = canonicalize_jcs_bytes(body)?;
    let signature = WireSignatureInput {
        method: "POST",
        target: PATH,
        timestamp_secs: NOW,
        nonce: &format!("attendance-test-{}", NONCE.fetch_add(1, Ordering::Relaxed)),
        jcs_body: &bytes,
    }
    .header_value("payroll", &test_signing_key());
    let req = Request::post(PATH)
        .header("content-type", "application/json")
        .header("X-Axioma-Wire-Signature", signature)
        .header("Idempotency-Key", body["batchId"].as_str().ok_or("uuid")?)
        .body(Body::from(bytes))?;
    let r = app.clone().oneshot(req).await?;
    let actual = r.status().as_u16();
    let mime = r.headers()["content-type"].to_str()?.to_owned();
    let raw = to_bytes(r.into_body(), 65536).await?;
    let value: Value = serde_json::from_slice(&raw)?;
    revisions::private(std::str::from_utf8(&raw)?);
    if actual != 200 {
        assert!(mime.starts_with("application/problem+json"));
        assert_eq!(value["status"], actual);
    }
    Ok((actual, value))
}
async fn post(app: &Router, body: &Value, status: u16, code: &str) -> Check<Value> {
    let (actual, value) = request(app, body).await?;
    assert_eq!(actual, status, "batch {} {value}", body["batchId"]);
    if actual != 200 {
        assert_eq!(value["code"], code, "{value}");
    }
    Ok(value)
}
async fn exercise(server: Option<&TestPg19>) -> Check {
    let log = tempfile::NamedTempFile::new()?;
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_writer(Arc::new(log.reopen()?))
        .finish();
    scenario(server).with_subscriber(subscriber).await?;
    let text = std::fs::read_to_string(log.path())?;
    assert!(text.contains("internal error returned to client"));
    assert!(text.contains("aifina.tax.storage_error"));
    assert!(text.contains("correlation_id="));
    assert!(!text.contains("attendance interruption"));
    revisions::private(&text);
    Ok(())
}
async fn scenario(server: Option<&TestPg19>) -> Check {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("attendance.db");
    let host = catalog::upgrade(dir.path(), &path, server).await?;
    let denied = host.app("*", false).await?;
    let problem = post(
        &denied,
        &batch(1),
        402,
        "aifina.lic.slot_payroll_zup_required",
    )
    .await?;
    assert!(problem["hint"].is_string());
    drop(denied);
    host.expect("SELECT count(*) FROM seam_attendance_inbox", 0)
        .await?;
    let app = host.app("*", true).await?;
    payout::exercise(&host, &app).await?;
    revisions::exercise(&host, &app).await?;
    let mut lost = batch(6);
    lost["employeeShifts"][0]["hoursScaled2"] = json!(615);
    post(&app, &lost, 200, "").await?;
    drop(app);
    host.shutdown().await?;
    assert!(local(&path, 9).is_err());
    let host = Host {
        file: local(&path, 7)?,
        server: catalog::connect(server).await?,
    };
    let app = host.app("*", false).await?;
    let replay = post(&app, &lost, 200, "").await?;
    let receipt = replay["cmdReceiptId"].as_str().ok_or("missing receipt")?;
    let inbox = replay["data"]["inboxId"].as_str().ok_or("missing inbox")?;
    let expected = canonicalize_jcs_string(&json!({
        "inboxId":inbox,"status":"QUEUED_RETRO","periodMonth":"2026-04","halfMonthScope":"FULL_MONTH"
    }))?;
    let digest = aifina_core::jcs_sha256_hex(&lost)?;
    host.expect(&format!("SELECT count(*) FROM cmd_receipt r JOIN seam_attendance_inbox i ON i.org_id=r.org_id AND i.digest_sha256_hex=r.payload_sha256
        JOIN pay_retro_recalc_queue q ON q.org_id=i.org_id AND q.inbox_id=i.id
        JOIN sys_outbox o ON o.org_id=r.org_id AND o.event_id=r.id
        WHERE r.id='{receipt}' AND r.payload_sha256='{digest}' AND i.revision_no=6 AND i.id='{inbox}'
        AND q.status='PENDING_ZUP_RETRO' AND o.topic='payroll.retro.queued' AND o.payload_jcs='{expected}'"),1).await?;
    assert_eq!(replay["idempotencyReplayed"], true);
    let mut changed = lost;
    changed["employeeShifts"][0]["hoursScaled2"] = json!(500);
    post(&app, &changed, 409, STALE).await?;
    host.expect(
        "SELECT count(*) FROM seam_attendance_inbox WHERE revision_no=6",
        1,
    )
    .await?;
    revisions::persisted(&host).await?;
    drop(app);
    host.shutdown().await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn encrypted_attendance() -> Check {
    exercise(None).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routed_attendance() -> Check {
    static SERVER: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = SERVER
        .get_or_init(|| TestPg19::start("metadata", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    exercise(Some(pg)).await
}
