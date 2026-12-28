//! Exercise independent sibling routers on the same durable registry and tenant writer.
#[path = "sibling_restart/claims.rs"]
mod claims;
#[path = "sibling_restart/closing.rs"]
mod closing;
#[path = "sibling_restart/invoices.rs"]
mod invoices;
#[path = "../../bridges/tests/support/launch.rs"]
mod launch;
#[path = "support/pg_database.rs"]
mod pg_database;

use aifina_api::{ApiState, PgServerConfig, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::SigningKey;
use aifina_core::{CommandReceiptId, SessionId, TenantCtx, canonicalize_jcs_bytes};
use pg_database::TestDatabase;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgPool};
use std::{path::Path, process::Command, sync::Arc};
use aifina_store_pg::{self as pg, TenantPrologueCtx};
use aifina_store_sqlite::{
    adapters as local,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use zeroize::Zeroizing;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const ORG: &str = "org_01J00000000000000000000001";
const OTHER: &str = "org_01J0000000000000000000000B";
const TEN: &str = "ten_01J00000000000000000000001";
const FOREIGN_TENANT: &str = "ten_01J00000000000000000000002";
const FOREIGN_ORG: &str = "org_01J0000000000000000000000C";
const USER: &str = "usr_01J00000000000000000000001";
const DIR: &str = "dir_00000000000000000000000006";
const DEAL: &str = "01963a80-7c10-7000-8000-0000000000da";
const LIST: &str = "/api/v1/seams/sibling/deals/01963a80-7c10-7000-8000-0000000000da/invoices";
const NOW: i64 = 1_800_000_000;
const PLACES: &str = include_str!("fixtures/sibling/placements.json");
const BASE: &str = include_str!("../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");

fn ctx() -> Result<TenantCtx> {
    Ok(serde_json::from_value(
        json!({"tenantId":TEN,"orgId":ORG,"actorId":USER,"actorKind":"human","activeRoleId":"chief_accountant","sessionId":SessionId::generate(),"correlationId":CommandReceiptId::generate(),"policyEpoch":1,"staffEpoch":1,"visibleDirectionIds":"*","readSensitive":true}),
    )?)
}
fn seed() -> Result<String> {
    let seed =
        include_str!("../../testkit/fixtures/primary_document/seed.sql").replace("{org}", ORG);
    let links = include_str!("fixtures/sibling/identities.sql").replace("'SIBLING'", "'EXT_DEALS'");
    let (currency, rest) = seed.split_once(';').ok_or("currency parent")?;
    Ok(format!("{currency};{links}{rest}"))
}
// Baseline installers drop and recreate guarded triggers. Bootstrap the empty
// encrypted file before attaching the runtime authorizer, as in the journal fixture.
fn bootstrap(path: &Path, ddl: &str) -> Result {
    assert!(!path.exists());
    let db = rusqlite::Connection::open(format!(
        "file:{}?cipher=chacha20&key=raw:hex:{}",
        path.display(),
        hex::encode([7; 32])
    ))?;
    db.execute_batch("PRAGMA foreign_keys=ON; BEGIN IMMEDIATE")?;
    db.execute_batch(ddl)?;
    db.execute_batch("COMMIT")?;
    Ok(())
}
fn open(path: &Path, key: u8) -> Result<Arc<SqliteLifecycleHost>> {
    Ok(Arc::new(SqliteLifecycleHost::open(
        path,
        &Zeroizing::new([key; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        1,
    )?))
}
#[derive(Clone)]
struct Replica {
    seat: Option<axum::http::HeaderValue>,
    state: Arc<ApiState>,
    app: Router,
}
impl Replica {
    async fn new(host: Option<&Arc<SqliteLifecycleHost>>, stop: CancellationToken) -> Result<Self> {
        let s = if let Some(h) = host {
            let mut s = ApiState::new(Default::default(), Default::default());
            s.configure_sibling_sqlite(h.clone(), serde_json::from_str(PLACES)?)
                .await?;
            for (kid, seed) in [("old", 7), ("new", 8)] {
                s.sibling_verifying_keys.insert(
                    kid.into(),
                    SigningKey::from_bytes(&[seed; 32]).verifying_key(),
                );
            }
            s
        } else {
            ApiState::new_production_pg(Default::default(), PgServerConfig::from_env()?, stop)
                .await?
        };
        s.set_clock_override_epoch_secs(Some(NOW));
        for org in [ORG, OTHER] {
            s.mark_org_boot_verified(org, "sibling", 1);
            let org_id = aifina_core::OrgId::parse(org)?;
            s.authz
                .set_governance_mode(&org_id, SodGovernanceMode::SoloFasttrack);
            for role in ["builtin.chief_accountant", "builtin.org_admin"] {
                s.authz.grant_role(
                    UserRoleAssignment {
                        id: format!("grant-{org}-{role}"),
                        org_id: org_id.clone(),
                        user_id: USER.into(),
                        role_id: role.into(),
                        valid_from_secs: 0,
                        valid_to_secs: None,
                        granted_by: "owner".into(),
                        grant_reason: "sibling".into(),
                    },
                    SodGovernanceMode::SoloFasttrack,
                )?;
            }
            s.authz.with_lock(|a| {
                a.direction_scopes
                    .insert((org.into(), USER.into()), vec![DIR.into()]);
                Ok(())
            })?;
        }
        let state = Arc::new(s);
        Ok(Self {
            app: build_router(state.clone()),
            seat: None,
            state,
        })
    }

    async fn send(&self, path: &str, key: &str, body: &Value, token: &str) -> Result<Reply> {
        let request = if body.is_null() {
            Request::get(path).body(Body::empty())?
        } else {
            Request::post(path)
                .header("Idempotency-Key", key)
                .header("Content-Type", "application/json")
                .body(Body::from(canonicalize_jcs_bytes(body)?))?
        };
        let mut request = request;
        if let Some(grant) = &self.seat {
            request.headers_mut().insert("x-seat-grant", grant.clone());
        }
        request
            .headers_mut()
            .insert("X-Sibling-Token", token.parse()?);
        let response = self.app.clone().oneshot(request).await?;
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, 1 << 20).await?;
        let value: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(canonicalize_jcs_bytes(&value)?, bytes.as_ref());
        Ok(Reply {
            status: parts.status.as_u16(),
            replayed: parts
                .headers
                .get("X-Idempotency-Replayed")
                .is_some_and(|v| v == "true"),
            value,
        })
    }
    async fn call(&self, path: &str, key: &str, body: &Value) -> Result<Reply> {
        self.send(path, key, body, &token(|_| {})?).await
    }
}
fn token(edit: impl FnOnce(&mut Value)) -> Result<String> {
    let mut c = launch::claims(CommandReceiptId::generate().as_str(), NOW);
    edit(&mut c);
    launch::sign("new", 8, &c)
}
struct Reply {
    status: u16,
    replayed: bool,
    value: Value,
}
impl Reply {
    fn check(&self, status: u16, code: &str) {
        assert_eq!(self.status, status, "{}", self.value);
        if status >= 400 {
            assert_eq!(self.value["code"], code, "{}", self.value);
            assert_eq!(self.value["status"], status);
        }
    }
    fn receipt(&self) -> Result<CommandReceiptId> {
        Ok(CommandReceiptId::parse(
            self.value["meta"]["cmdReceiptId"]
                .as_str()
                .ok_or("receipt id")?,
        )?)
    }
}
struct Cluster {
    a: Replica,
    b: Replica,
    host: Option<Arc<SqliteLifecycleHost>>,
    stop: CancellationToken,
}
impl Cluster {
    async fn start(path: Option<&Path>) -> Result<Self> {
        let host = path.map(|p| open(p, 7)).transpose()?;
        let stop = CancellationToken::new();
        Ok(Self {
            a: Replica::new(host.as_ref(), stop.clone()).await?,
            b: Replica::new(host.as_ref(), stop.clone()).await?,
            host,
            stop,
        })
    }
    fn router(&self) -> Result<&pg::PlacementRouter> {
        Ok(self
            .a
            .state
            .placement_router
            .as_deref()
            .ok_or("missing router")?)
    }
    fn cp(&self) -> Result<&PgPool> {
        Ok(self.router()?.cp_pool().ok_or("missing CP")?)
    }
    async fn rows(&self, sql: &str) -> Result<Vec<String>> {
        if let Some(h) = &self.host {
            let tx = h.begin_immediate_write().await?;
            Ok(tx
                .conn()?
                .prepare(sql)?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        } else {
            let pool = self.router()?.rw_pool_for_pod("sibling").ok_or("pool")?;
            let mut tx = pg::begin_read_tx(
                &pool,
                &TenantPrologueCtx::from_verified_tenant_ctx(&ctx()?, 1, false)?,
            )
            .await?;
            Ok(sqlx::query_scalar(AssertSqlSafe(sql))
                .fetch_all(tx.conn())
                .await?)
        }
    }
    async fn fixture(&self, sql: &str) -> Result {
        if let Some(h) = &self.host {
            let tx = h.begin_immediate_write().await?;
            tx.conn()?.execute_batch(sql)?;
            tx.commit()?;
        } else {
            let admin = PgPool::connect(&std::env::var("SIBLING_FIXTURE_DSN")?).await?;
            let mut tx = pg::TenantTx::begin(
                &admin,
                pg::TenantTxPrologue::write(TenantPrologueCtx::from_verified_tenant_ctx(
                    &ctx()?,
                    1,
                    false,
                )?),
            )
            .await?;
            sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
            tx.commit().await?;
            admin.close().await;
        }
        Ok(())
    }
    async fn close(self) -> Result {
        self.stop.cancel();
        if let Some(h) = self.host {
            h.suspend_or_shutdown(true).await?;
        } else {
            for r in [self.a, self.b] {
                let router = r.state.placement_router.as_ref().ok_or("router")?;
                router.cp_pool().ok_or("cp")?.close().await;
                router
                    .rw_pool_for_pod("sibling")
                    .ok_or("pool")?
                    .close()
                    .await;
            }
        }
        Ok(())
    }
}
async fn exercise(path: Option<&Path>) -> Result {
    let f = Cluster::start(path).await?;
    let license = aifina_testkit::license::signed_license_for_account(
        &aifina_testkit::license::test_signing_key(),
        TEN,
        1,
        "2029-12-31T23:59:59Z",
    )?;
    let signed: Value = serde_json::from_str(&license)?;
    let raw = aifina_core::canonicalize_jcs_string(&signed["envelope"])?;
    if let Some(store) = &f.a.state.entitlement_store {
        let mut boot = ctx()?;
        boot.active_role_id = "builtin.instance_admin".into();
        for org in [ORG, OTHER] {
            boot.org_id = aifina_core::OrgId::parse(org)?;
            store
                .activate_axlic_for_ctx(&boot, &raw, jiff::Timestamp::now().as_second())
                .await?;
        }
    } else {
        use aifina_store_sqlite::licensing;
        let tx = f
            .host
            .as_ref()
            .ok_or("host")?
            .begin_immediate_write()
            .await?;
        aifina_licensing::apply_sqlite_licensing_migrations(tx.conn()?)?;
        let mut keys = aifina_licensing::TrustedKeyRing::empty();
        keys.insert(
            "axioma-lic-ed25519-2026-q4",
            aifina_testkit::license::test_signing_key().verifying_key(),
        );
        let store = aifina_licensing::SqliteEntitlementStore::try_new(aifina_licensing::SqliteLicensingConfig {
            verifying_keys: keys,
            custom_schema_json: None,
            local_instance_id: None,
            local_hw_traits: None,
        })?;
        store
            .activate_axlic_on_conn(tx.conn()?, &ctx()?, &raw, NOW)
            .map_err(|e| format!("{e:?}"))?;
        tx.commit()?;
    }
    let grant = if f.host.is_none() {
        Some(seat::acquire(f.a.state.command_bus.as_ref(), &ctx()?).await?)
    } else {
        None
    };
    let header = grant
        .as_ref()
        .map(aifina_core::canonicalize_jcs_string)
        .transpose()?
        .map(|s| s.parse::<axum::http::HeaderValue>())
        .transpose()?;
    pg::licensing::seat_lease_repo::with_seat_grant(grant, restarts(f, path, header)).await
}

#[path = "support/seat.rs"]
mod seat;

async fn restarts(
    mut f: Cluster,
    path: Option<&Path>,
    grant: Option<axum::http::HeaderValue>,
) -> Result {
    let bind = |f: &mut Cluster| {
        f.a.seat.clone_from(&grant);
        f.b.seat.clone_from(&grant);
    };
    bind(&mut f);
    claims::race(&f).await?;
    let invoice = invoices::create(&f).await?;
    let executed = closing::execute(&f).await?;
    let event = closing::publish(&f).await?;
    f.a.state.set_clock_override_epoch_secs(None);
    Box::pin(invoices::books(&f)).await?;
    f.a.state.set_clock_override_epoch_secs(Some(NOW));
    f.close().await?;
    if let Some(p) = path {
        assert!(open(p, 8).is_err());
    }
    let mut f = Cluster::start(path).await?;
    bind(&mut f);
    claims::expiry(&f).await?;
    invoices::replay(&f, &invoice).await?;
    let mut received = std::collections::BTreeSet::new();
    invoices::delivery(&f, &mut received, false).await?;
    closing::compensate(&f, &executed).await?;
    f.close().await?;
    let mut f = Cluster::start(path).await?;
    bind(&mut f);
    closing::verify(&f).await?;
    closing::read_event(&f, &event).await?;
    invoices::verify_books(&f).await?;
    invoices::settlement(&f).await?;
    claims::isolation(&f).await?;
    invoices::delivery(&f, &mut received, true).await?;
    invoices::pages(&f).await?;
    claims::outage(&f).await?;
    Ok(())
}
#[tokio::test]
async fn encrypted_restart() -> Result {
    let dir = tempfile::tempdir()?;
    let p = dir.path().join("books.db");
    {
        bootstrap(&p, BASE)?;
        let h = open(&p, 7)?;
        let tx = h.begin_immediate_write().await?;

        local::apply_data_plane_migrations(tx.conn()?)?;
        tx.conn()?.execute_batch(&seed()?)?;
        tx.commit()?;
        h.suspend_or_shutdown(true).await?;
    }
    exercise(Some(&p)).await
}

#[tokio::test]
async fn postgres_restart() -> Result {
    // Isolate environment-based production keys from other tests in this binary.
    if std::env::var_os("SIBLING_FIXTURE_DSN").is_some() {
        return exercise(None).await;
    }
    let (db, admin) = TestDatabase::create("sibling", true).await?;
    sqlx::raw_sql(AssertSqlSafe(seed()?))
        .execute(&admin)
        .await?;
    sqlx::query("ALTER ROLE cp_entitlement_applier PASSWORD 'sibling_test_applier'")
        .execute(&admin)
        .await?;
    pg::apply_data_plane_p23_migrations(&admin).await?;
    for org in [ORG, OTHER] {
        pg::metadata_database::seed_pg_org_and_accounts(&admin, TEN, org, 1, "ACTIVE", false)
            .await?;
    }
    sqlx::raw_sql(AssertSqlSafe(format!("INSERT INTO aifina_cp.cp_tenant_account(id,owner_identity_id,display_name,tier_plan) VALUES('{TEN}','{USER}','Sibling','START');
 INSERT INTO aifina_cp.cp_pod_catalog(pod_id,tier_kind,odyssey_rw_endpoint,odyssey_ro_endpoint,direct_pg_migrator_dsn_ref,capacity_max_orgs,status)
 VALUES('sibling','SHARED_POD','local','local','fixture',10,'ONLINE_ACCEPTING');
 INSERT INTO aifina_cp.cp_tenant_placement(org_id,tenant_account_id,pod_id,db_name,affinity_bucket,quota_rank,placement_epoch,freeze_state)
 SELECT id,tenant_account_id,'sibling','sibling',1,100,1,'ACTIVE' FROM core_organization;"))).execute(&admin).await?;
    pg::metadata_database::seed_pg_org_and_accounts(
        &admin,
        FOREIGN_TENANT,
        FOREIGN_ORG,
        1,
        "ACTIVE",
        false,
    )
    .await?;
    let dir = tempfile::tempdir()?;
    let p = dir.path();
    let key = |seed| {
        STANDARD.encode(
            SigningKey::from_bytes(&[seed; 32])
                .verifying_key()
                .to_bytes(),
        )
    };
    let places: Value = serde_json::from_str(PLACES)?;
    std::fs::write(
        p.join("config"),
        canonicalize_jcs_bytes(&json!({"keys":{"old":key(7),"new":key(8)},"placements":places}))?,
    )?;
    std::fs::write(p.join("authority"), "01".repeat(32))?;
    std::fs::write(p.join("partner"), "02".repeat(32))?;
    // A shared target can be cleaned after startup. On Linux the running
    // executable remains available through procfs even if its path is gone.
    #[cfg(target_os = "linux")]
    let executable = "/proc/self/exe";
    #[cfg(not(target_os = "linux"))]
    let executable = std::env::current_exe()?;
    let child = Command::new(executable)
        .args(["--exact", "postgres_restart", "--nocapture"])
        .env(
            "SIBLING_FIXTURE_DSN",
            db.dsn("postgres", "api_fixture_admin"),
        )
        .env("AIFINA_SIBLING_CONFIG", p.join("config"))
        .env(
            "AIFINA_CP_PG_DSN",
            db.dsn("aifina_cp_runtime", "aifina_cp_pw"),
        )
        .env("AIFINA_CP_ENTITLEMENT_APPLIER_DSN", db.dsn("cp_entitlement_applier","sibling_test_applier"))
        .env("AIFINA_DP_RW_DSN", db.dsn("aifina_runtime", "aifina_rt_pw"))
        .env("AIFINA_DP_POD_ID", "sibling")
        .env("AIFINA_PII_RETENTION_KEYRING_PATH", p.join("retention.jcs"))
        .env("AIFINA_CP_AUTHORITY_SIGNING_KEY_PATH", p.join("authority"))
        .env(
            "AIFINA_PARTNER_ASSERTION_SIGNING_KEY_PATH",
            p.join("partner"),
        )
        .env(
            "AIFINA_AXLIC_VERIFYING_KEYS_JSON",
            json!({"keys":{"axioma-lic-ed25519-2026-q4":STANDARD.encode(aifina_testkit::license::test_signing_key().verifying_key().to_bytes())}}).to_string(),
        )
        .status()?;
    assert!(child.success(), "{child}");
    Ok(())
}
