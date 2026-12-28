//! Signed procurements on an upgraded encrypted file and a routed PG19 database.
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_api::{ApiConfig, ApiState, build_router, wire::WireSignatureInput};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes, jcs_sha256_hex};
use aifina_ports::{CommandBus, CommandEnvelope, FileCustodyPort};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use aifina_store_pg::{self as pg, PgPool, metadata_database as database};
use aifina_store_sqlite::{
    adapters,
    local_vault_cas_adapter::LocalVaultCasAdapter,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::{license::test_signing_key, vat_scenario::fixtures};
use tower::ServiceExt;

#[path = "procurement_restart/catalog.rs"]
mod catalog;
#[path = "support/journal_host.rs"]
#[expect(
    dead_code,
    reason = "Use placement with a populated predecessor database"
)]
mod journal_host;
use pg_session::client::license as licensed_bus;
#[path = "procurement_restart/milestones.rs"]
mod milestones;
#[path = "support/pg_database.rs"]
#[expect(
    dead_code,
    reason = "Both catalogs require the table section before installing guards"
)]
mod pg_database;
#[path = "procurement_restart/statements.rs"]
mod statements;
use pg_database::TestDatabase;
type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
const DB: &str = "procurement";
const ORG: &str = "org_01J00000000000000000000001";
const OTHER: &str = "org_01J0000000000000000000000B";
const TEN: &str = "ten_01J00000000000000000000001";
const ACTOR: &str = "usr_01J00000000000000000000001";
const DIR: &str = "dir_01J00000000000000000000002";
const ART: &str = "art_01J00000000000000000000002";
const DAY: &str = "2026-04-14";
const BANK: &str = "pay_00000000000000000000000001";
const ACCOUNT: &str = "40702810200000000001";
const IGK: &str = "00000000000000000001";
const INVALID: &str = "aifina.validation.invalid_payload";
const MISMATCH: &str = "aifina.idempotency.fingerprint_mismatch";
const PATH: &str = "/api/v1/seams/procurement/contracts";

fn context() -> Check<TenantCtx> {
    Ok(TenantCtx {
        tenant_id: TEN.parse()?,
        org_id: ORG.parse()?,
        actor_id: ACTOR.parse()?,
        session_id: "ses_01J00000000000000000000001".parse()?,
        ..journal_host::ctx()
    })
}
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
    bus: pg_session::SessionBus,
    runtime: PgPool,
    admin: PgPool,
}
impl Server {
    async fn tx(&self, c: &TenantCtx) -> Check<pg::TenantTx<'_>> {
        let scope = pg::TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
        Ok(pg::begin_write_tx(&self.runtime, &scope).await?)
    }
    fn placement(&self, c: &TenantCtx) -> Arc<pg::PlacementRouter> {
        journal_host::placement(&self.runtime, &[c])
    }
}
struct Host {
    file: Arc<SqliteLifecycleHost>,
    home: std::path::PathBuf,
    server: Option<Server>,
    vault: Arc<LocalVaultCasAdapter>,
    now: i64,
}
impl Host {
    async fn open(dir: &Path, db: Option<&TestDatabase>, now: i64) -> Check<Self> {
        let server = if let Some(db) = db {
            let runtime = PgPool::connect(&db.dsn("aifina_runtime", "aifina_rt_pw")).await?;
            let owner = context()?;
            let sibling = TenantCtx {
                org_id: OTHER.parse()?,
                ..owner.clone()
            };
            let router = journal_host::placement(&runtime, &[&owner, &sibling]);
            let bus = pg_session::SessionBus::new(
                pg::PgCommandBus::new(router.clone(), Arc::default()),
                router,
            )?;
            Some(Server {
                bus,
                runtime,
                admin: PgPool::connect(&db.dsn("postgres", "api_fixture_admin")).await?,
            })
        } else {
            None
        };
        Ok(Self {
            server,
            file: local(&dir.join("ledger.db"), 7)?,
            home: dir.to_owned(),
            vault: Arc::new(LocalVaultCasAdapter::new(
                dir.join("vault"),
                [8; 32].into(),
            )?),
            now,
        })
    }
    async fn fixture(&self, sql: &str) -> Check {
        if let Some(pg) = &self.server {
            let scope = pg::TenantPrologueCtx::from_verified_tenant_ctx(&context()?, 1, false)?;
            let mut tx = pg::begin_write_tx(&pg.admin, &scope).await?;
            sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
            tx.commit().await?;
        } else {
            let tx = self.file.begin_immediate_write().await?;
            tx.conn()?.execute_batch(sql)?;
            tx.commit()?;
        }
        Ok(())
    }
    async fn rows(&self, sql: &str) -> Check<Vec<String>> {
        if let Some(pg) = &self.server {
            let mut tx = pg.tx(&context()?).await?;
            Ok(sqlx::query_scalar(AssertSqlSafe(sql))
                .fetch_all(tx.conn())
                .await?)
        } else {
            let tx = self.file.begin_immediate_write().await?;
            let result = tx
                .conn()?
                .prepare(sql)?
                .query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            tx.commit()?;
            Ok(result)
        }
    }
    async fn one(&self, sql: &str) -> Check<String> {
        let mut rows = self.rows(sql).await?;
        assert_eq!(rows.len(), 1, "{sql} {rows:?}");
        Ok(rows.remove(0))
    }
    async fn count(&self, from: &str, n: usize) -> Check {
        assert_eq!(
            self.one(&format!("SELECT CAST(count(*) AS TEXT) FROM {from}"))
                .await?,
            n.to_string(),
            "{from}"
        );
        Ok(())
    }
    async fn activate(&self) -> Check {
        use aifina_store_sqlite::licensing::{self, SqliteEntitlementStore, SqliteLicensingConfig};
        let mut c = context()?;
        c.active_role_id = "org_admin".into();
        if let Some(pg) = &self.server {
            let router = pg.placement(&c);
            let bus = pg::PgCommandBus::new(router.clone(), Arc::new(pg::PerOrgTokenBucket::new()));
            licensed_bus::activate_license(&licensed_bus::licensed_bus(bus, router)?, &c, 1)
                .await?;
        } else {
            let key = test_signing_key();
            let mut keys = aifina_licensing::TrustedKeyRing::empty();
            keys.insert("axioma-lic-ed25519-2026-q4", key.verifying_key());
            let store = SqliteEntitlementStore::try_new(SqliteLicensingConfig {
                verifying_keys: keys,
                custom_schema_json: None,
                local_instance_id: None,
                local_hw_traits: None,
            })?;
            let license: Value =
                serde_json::from_str(&aifina_testkit::license::signed_license_for_account(
                    &key,
                    TEN,
                    1,
                    "2029-12-31T23:59:59Z",
                )?)?;
            let tx = self.file.begin_immediate_write().await?;
            aifina_licensing::apply_sqlite_licensing_migrations(tx.conn()?)?;
            store
                .activate_axlic_on_conn(
                    tx.conn()?,
                    &c,
                    &aifina_core::canonicalize_jcs_string(&license["envelope"])?,
                    self.now,
                )
                .map_err(|e| format!("{e:?}"))?;
            tx.commit()?;
        }
        Ok(())
    }
    async fn dispatch(
        &self,
        mut c: TenantCtx,
        key: &str,
        idem: &str,
        v: Value,
    ) -> Result<Value, ProblemDetails> {
        let now = self.now * 1000;
        if let Some(pg) = &self.server {
            let r = pg
                .bus
                .dispatch(
                    &c,
                    CommandEnvelope {
                        command_key: key.into(),
                        payload: v,
                        idempotency_key: idem.into(),
                    },
                )
                .await?;
            return Ok(r.data);
        }
        c.active_role_id = "standalone_owner".into();
        let err = |e: aifina_store_sqlite::standalone_db_opener::SqliteOpenError| {
            ProblemDetails::from_code("aifina.store.unavailable", e.to_string())
        };
        let tx = self.file.begin_immediate_write().await.map_err(err)?;
        let db = tx.conn().map_err(err)?;
        let raw = if key.starts_with("coa.") {
            adapters::coa::dispatch(db, &c, key, &v, now)?
        } else if key.starts_with("settlement.") {
            adapters::settlement::dispatch(db, &c, key, &v, idem, now)?
        } else if key == "ledger.post_manual_memo" {
            adapters::journal::dispatch(db, &c, key, &v, idem, now)?
        } else if adapters::tax::command_ability(key).is_some() {
            Some(adapters::tax::command(db, &c, key, &v, idem, now)?)
        } else {
            adapters::metadata::dispatch(db, &c, key, &v, idem, now, false)?;
            None
        };
        tx.commit().map_err(err)?;
        serde_json::from_str(raw.as_deref().unwrap_or("null"))
            .map_err(|e| ProblemDetails::from_code("aifina.tax.storage_error", e.to_string()))
    }
    async fn send(&self, key: &str, idem: &str, v: Value) -> Check<Value> {
        let mut c = context()?;
        if key == "tax.install_pack" {
            c.active_role_id = "org_admin".into()
        }
        if key.starts_with("ledger.period.") {
            c.active_role_id = "owner".into()
        }
        Ok(self
            .dispatch(c, key, idem, v)
            .await
            .map_err(|e| format!("{key}: {e:?}"))?)
    }
    fn app(&self, dir: &Path, unit: &str, grant: bool) -> Check<Router> {
        let mut state = ApiState::new(ApiConfig::default(), Default::default());
        state.set_clock_override_epoch_secs(Some(self.now));
        if grant {
            state.authz.grant_role(
                UserRoleAssignment {
                    id: "procurement".into(),
                    org_id: ORG.parse()?,
                    user_id: ACTOR.into(),
                    role_id: "builtin.chief_accountant".into(),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "owner".into(),
                    grant_reason: "import".into(),
                },
                SodGovernanceMode::SoloFasttrack,
            )?;
        }
        state.authz.with_lock(|a| {
            a.direction_scopes
                .insert((ORG.into(), ACTOR.into()), vec!["*".into()]);
            Ok(())
        })?;
        let config = json!({"schema_dir":dir,"bindings":{"producer":{"key":STANDARD.encode(test_signing_key().verifying_key().as_bytes()),"external_system":"PROCUREMENT","persona":"chief_accountant","actor_id":ACTOR,"tenant_id":TEN,"org_id":ORG}},"contracts":{"producer":milestones::contracts(unit)}});
        state.configure_procurement_sqlite(
            self.file.clone(),
            self.vault.clone(),
            &canonicalize_jcs_bytes(&config)?,
        )?;
        if let Some(pg) = &self.server {
            state.placement_router = Some(pg.placement(&context()?))
        }
        Ok(build_router(Arc::new(state)))
    }
    async fn post(
        &self,
        app: &Router,
        v: &Value,
        key: &str,
        status: u16,
        code: &str,
    ) -> Check<Value> {
        static N: AtomicU64 = AtomicU64::new(1);
        let raw = canonicalize_jcs_bytes(v)?;
        let signature = WireSignatureInput {
            method: "POST",
            target: PATH,
            timestamp_secs: self.now,
            nonce: &format!("procurement-test-{}", N.fetch_add(1, Ordering::Relaxed)),
            jcs_body: if status == 401 { b"{}" } else { &raw },
        }
        .header_value("producer", &test_signing_key());
        let r = app
            .clone()
            .oneshot(
                Request::post(PATH)
                    .header("content-type", "application/json")
                    .header("Idempotency-Key", format!("procurement-{key}"))
                    .header("X-Axioma-Wire-Signature", signature)
                    .body(Body::from(raw))?,
            )
            .await?;
        let actual = r.status().as_u16();
        let mime = r.headers()["content-type"].to_str()?.to_owned();
        let bytes = to_bytes(r.into_body(), 65536).await?;
        let result: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(actual, status, "{key} {result}");
        if status != 200 {
            assert!(mime.starts_with("application/problem+json"));
            assert_eq!(result["status"], status);
            assert_eq!(result["code"], code, "{result}");
        }
        Ok(result)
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

async fn exercise(pg: bool) -> Check {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    zip::ZipArchive::new(std::io::Cursor::new(include_bytes!(
        "../../../packs/ru/atcp/schemas/primary-titles.zip"
    )))?
    .extract(root)?;
    let db = catalog::upgrade(root, pg).await?;
    // The real pack installer checks the timestamp against its host clock.
    let now = jiff::Timestamp::now().as_second();
    let mut host = Host::open(root, db.as_ref(), now).await?;
    host.activate().await?;
    let unit = milestones::setup(&host).await?;
    if pg {
        host.now = jiff::Timestamp::now().as_second() + 1;
    }
    let now = host.now;
    let app = host.app(root, &unit, true)?;
    let accepted = milestones::exercise(&host, &app, &host.app(root, &unit, false)?).await?;
    let decision = statements::exercise(&host).await?;
    catalog::isolation(&host).await?;
    drop(app);
    host.shutdown().await?;
    assert!(local(&root.join("ledger.db"), 9).is_err());
    let host = Host::open(root, db.as_ref(), now).await?;
    let app = host.app(root, &unit, true)?;
    statements::restart(&host, decision).await?;
    milestones::restart(&host, &app, accepted).await?;
    drop(app);
    host.shutdown().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn encrypted_procurement() -> Check {
    exercise(false).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routed_procurement() -> Check {
    exercise(true).await
}
