//! Populated inventory upgrades and signed fiscal effects through both transaction hosts.
#![forbid(unsafe_code)]
use aifina_api::{ApiConfig, ApiState, build_router, wire::WireSignatureInput};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{
    ProblemDetails, TenantCtx, canonicalize_jcs_bytes, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ports::{CommandBus, CommandEnvelope, licensing::seat_lease::SeatLeaseGrant};
use aifina_store_pg::{self as pg, PgPool, metadata_database as database};
use aifina_store_sqlite::{
    adapters,
    local_vault_cas_adapter::LocalVaultCasAdapter,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_store_sqlite::{
    adapters::catering::fixtures::*,
    licensing::{self, SqliteEntitlementStore, SqliteLicensingConfig},
};
use aifina_testkit::{license::test_signing_key, vat_scenario::fixtures};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::Signer;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tower::ServiceExt;

#[path = "catering_stock_restart/catalog.rs"]
mod catalog;
#[path = "support/journal_host.rs"]
#[expect(
    dead_code,
    reason = "Use placement and context with independent predecessor catalogs"
)]
mod journal_host;
#[path = "support/pg_database.rs"]
#[expect(dead_code, reason = "Migrations require an archived baseline")]
mod pg_database;
#[path = "../../aifina-store-pg/tests/acquiring_storage/seed.rs"]
mod seed;
#[path = "catering_stock_restart/settlement.rs"]
mod settlement;
#[path = "catering_stock_restart/valuation.rs"]
mod valuation;
use pg_database::TestDatabase;
type Test<T = ()> = Result<T, Error>;
const DB: &str = "stock";
const OTHER: &str = "org_01J0000000000000000000000B";
const TEN: &str = "ten_01J00000000000000000000001";
const ACTOR: &str = "usr_01J00000000000000000000001";
const INVALID: &str = "aifina.validation.invalid_payload";
const MISMATCH: &str = "aifina.idempotency.fingerprint_mismatch";
fn context() -> Test<TenantCtx> {
    Ok(TenantCtx {
        tenant_id: TEN.parse()?,
        org_id: ORG.parse()?,
        actor_id: ACTOR.parse()?,
        ..journal_host::ctx()
    })
}
fn local(path: &Path, key: u8) -> Test<Arc<SqliteLifecycleHost>> {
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
    async fn tx(&self, c: &TenantCtx) -> Test<pg::TenantTx<'_>> {
        let scope = pg::TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
        Ok(pg::begin_write_tx(&self.runtime, &scope).await?)
    }
    fn placement(&self, c: &TenantCtx) -> Arc<pg::PlacementRouter> {
        journal_host::placement(&self.runtime, &[c])
    }
}
struct Host {
    file: Arc<SqliteLifecycleHost>,
    server: Option<Server>,
    vault: Arc<LocalVaultCasAdapter>,
    seat: std::sync::Mutex<Option<SeatLeaseGrant>>,
    now: i64,
}
impl Host {
    fn seat_grant(&self) -> Option<SeatLeaseGrant> {
        self.seat.lock().ok().and_then(|g| g.clone())
    }
    async fn open(dir: &Path, name: &str, db: Option<&TestDatabase>) -> Test<Self> {
        let server = if let Some(db) = db {
            Some(Server {
                runtime: PgPool::connect(&db.dsn("aifina_runtime", "aifina_rt_pw")).await?,
                admin: PgPool::connect(&db.dsn("postgres", "api_fixture_admin")).await?,
            })
        } else {
            None
        };
        Ok(Self {
            server,
            file: local(&dir.join(name), 7)?,
            vault: Arc::new(LocalVaultCasAdapter::new(
                dir.join("vault"),
                [8; 32].into(),
            )?),
            seat: std::sync::Mutex::new(None),
            now: jiff::Timestamp::now().as_second(),
        })
    }
    async fn fixture(&self, sql: &str) -> Test {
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
    async fn fail_insert(&self, table: &str) -> Test<String> {
        let (fail, remove) = if self.server.is_some() {
            (format!("CREATE FUNCTION fail_close() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'late close'; END $$;
            CREATE TRIGGER reject_close BEFORE INSERT ON {table} FOR EACH ROW EXECUTE FUNCTION fail_close();"),
            format!("DROP TRIGGER reject_close ON {table}; DROP FUNCTION fail_close();"))
        } else {
            (
                format!(
                    "CREATE TRIGGER reject_close BEFORE INSERT ON {table} BEGIN SELECT RAISE(ABORT,'late close'); END;"
                ),
                "DROP TRIGGER reject_close;".into(),
            )
        };
        self.fixture(&fail).await?;
        Ok(remove)
    }
    async fn rows(&self, sql: &str) -> Test<Vec<String>> {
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
    async fn one(&self, sql: &str) -> Test<String> {
        let mut rows = self.rows(sql).await?;
        assert_eq!(rows.len(), 1, "{sql} {rows:?}");
        Ok(rows.remove(0))
    }
    async fn count(&self, from: &str, n: usize) -> Test {
        assert_eq!(
            self.one(&format!("SELECT CAST(count(*) AS TEXT) FROM {from}"))
                .await?,
            n.to_string(),
            "{from}"
        );
        Ok(())
    }

    async fn expect(&self, q: &str, n: usize) -> Test {
        assert_eq!(
            self.one(&q.replacen("count(*)", "CAST(count(*) AS TEXT)", 1))
                .await?,
            n.to_string(),
            "{q}"
        );
        Ok(())
    }
    async fn app(&self, first: bool) -> Test<Router> {
        let mut state = ApiState::new(ApiConfig::default(), Default::default());
        state.set_clock_override_epoch_secs(Some(self.now));
        let sk = test_signing_key();
        let vk = sk.verifying_key();
        let mut keys = aifina_licensing::TrustedKeyRing::empty();
        keys.insert("axioma-lic-ed25519-2026-q4", vk);
        let store = SqliteEntitlementStore::try_new(SqliteLicensingConfig {
            verifying_keys: keys.clone(),
            custom_schema_json: None,
            local_instance_id: None,
            local_hw_traits: None,
        })?;
        let mut c = context()?;
        c.active_role_id = "org_admin".into();
        let mut grant: Value =
            serde_json::from_str(&aifina_testkit::license::signed_license_for_account(
                &sk,
                TEN,
                1,
                "2029-12-31T23:59:59Z",
            )?)?;
        let payload = &mut grant["envelope"]["payload"];
        payload["planeCTariffler"]["activeSlots"] =
            json!(["app:accounting", "conf:resto", "conf:trade_warehouse"]);
        grant["envelope"]["signatureEd25519"] =
            json!(STANDARD.encode(sk.sign(&canonicalize_jcs_bytes(payload)?).to_bytes()));
        let raw = canonicalize_jcs_string(&grant["envelope"])?;
        if first && self.server.is_none() {
            let tx = self.file.begin_immediate_write().await?;
            licensing::apply_sqlite_licensing_migrations(tx.conn()?)?;
            store
                .activate_axlic_on_conn(tx.conn()?, &c, &raw, self.now)
                .map_err(|e| format!("{e:?}"))?;
            tx.commit()?;
        }
        state.authz.grant_role(
            UserRoleAssignment {
                id: "catering".into(),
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
        state.authz.with_lock(|a| {
            a.direction_scopes
                .insert((ORG.into(), ACTOR.into()), vec!["*".into()]);
            Ok(())
        })?;

        let config = json!({"bindings":{"pos":{"key":STANDARD.encode(vk.as_bytes()),"persona":"chief_accountant","actor_id":ACTOR,"tenant_id":TEN,"org_id":ORG}},"outbound_kid":"issuer","outbound_seed_hex":hex::encode([9;32])});
        if let Some(pg) = &self.server {
            let router = pg.placement(&c);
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
            if first {
                store.activate_axlic_for_ctx(&c, &raw, self.now).await?;
            }
            let store = Arc::new(store);
            if let Ok(g) = valuation::acquire_seat(&router, &store, &c).await
                && let Ok(mut slot) = self.seat.lock()
            {
                *slot = Some(g);
            }
            state.semantic_query = Arc::new(pg::PgSemanticQuery::new(router.clone()));
            state.placement_router = Some(router);
            state.entitlement_store = Some(store);
            state.configure_catering_pg(self.vault.clone(), &canonicalize_jcs_bytes(&config)?)?;
        } else {
            state.configure_catering_sqlite(
                self.file.clone(),
                store,
                self.vault.clone(),
                &canonicalize_jcs_bytes(&config)?,
            )?;
        }
        Ok(build_router(Arc::new(state)))
    }
    async fn dispatch(
        &self,
        mut c: TenantCtx,
        key: &str,
        idem: &str,
        v: Value,
    ) -> Result<Value, ProblemDetails> {
        let now = jiff::Timestamp::now().as_millisecond();
        if let Some(pg) = &self.server {
            let bus =
                pg::PgCommandBus::new(pg.placement(&c), Arc::new(pg::PerOrgTokenBucket::new()));
            let r = pg::licensing::seat_lease_repo::with_seat_grant(
                self.seat_grant(),
                bus.dispatch(
                    &c,
                    CommandEnvelope {
                        command_key: key.into(),
                        payload: v,
                        idempotency_key: idem.into(),
                    },
                ),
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

        let raw = adapters::tax::command(db, &c, key, &v, idem, now)?;
        tx.commit().map_err(err)?;
        serde_json::from_str(&raw)
            .map_err(|e| ProblemDetails::from_code("aifina.tax.storage_error", e.to_string()))
    }
    async fn send(&self, key: &str, idem: &str, v: Value) -> Test<Value> {
        let mut c = context()?;
        if key == "tax.install_pack" {
            c.active_role_id = "org_admin".into()
        }

        Ok(self
            .dispatch(c, key, idem, v)
            .await
            .map_err(|e| format!("{key} {idem}: {e:?}"))?)
    }
    async fn request(
        &self,
        app: &Router,
        path: &str,
        v: &Value,
        key: &str,
        status: u16,
        code: &str,
    ) -> Test<Value> {
        static N: AtomicU64 = AtomicU64::new(1);
        let raw = canonicalize_jcs_bytes(v)?;
        let method = if v.is_null() { "GET" } else { "POST" };
        let signature = WireSignatureInput {
            method,
            target: path,
            timestamp_secs: self.now,
            nonce: &format!("catering-test-nonce-{}", N.fetch_add(1, Ordering::Relaxed)),
            jcs_body: if status == 401 { b"{}" } else { &raw },
        }
        .header_value("pos", &test_signing_key());
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("content-type", "application/json")
                    .header("Idempotency-Key", format!("catering-{key}"))
                    .header("X-Axioma-Wire-Signature", signature)
                    .body(if v.is_null() {
                        Body::empty()
                    } else {
                        Body::from(raw)
                    })?,
            )
            .await?;
        let actual = r.status().as_u16();
        let mime = r.headers()["content-type"].to_str()?.to_owned();
        let replay = r.headers().get("X-Idempotency-Replayed").cloned();
        let bytes = to_bytes(r.into_body(), 65536).await?;
        let result: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(actual, status, "{key} {result}");
        if matches!(status, 200 | 202) {
            assert_eq!(bytes.as_ref(), canonicalize_jcs_bytes(&result)?);
            if v.is_null() {
                return Ok(result);
            }
            let meta = &result["meta"];
            let _: aifina_core::CommandReceiptId =
                meta["cmdReceiptId"].as_str().ok_or("command id")?.parse()?;
            assert_eq!(meta["requestId"], meta["cmdReceiptId"]);
            let flag = replay.ok_or("replay header")?.to_str()?.parse::<bool>()?;
            if key == "after-reopen" || key.ends_with("-replay") {
                assert!(flag, "expected replay header true for {key}");
            }
        } else {
            assert!(mime.starts_with("application/problem+json"));
            assert_eq!(result["status"], status);
            assert_eq!(result["code"], code, "{result}");
        }
        Ok(result)
    }
    async fn shutdown(self) -> Test {
        if let Some(pg) = self.server {
            pg.runtime.close().await;
            pg.admin.close().await;
        }
        self.file.suspend_or_shutdown(true).await?;
        Ok(())
    }
}

async fn scenario(pg: bool) -> Test {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let [restaurant, db] = catalog::upgrade(root, pg).await?;
    let h = Host::open(root, DB, db.as_ref()).await?;
    let unlicensed = h.app(false).await?;
    let source = custody(&*h.vault, &ORG.parse()?, shift()).await?;
    h.request(
        &unlicensed,
        settlement::PATH,
        &source,
        "missing-slot",
        402,
        "aifina.lic.slot_resto_required",
    )
    .await?;
    drop(unlicensed);
    let app = h.app(true).await?;
    settlement::install(&h).await?;
    let shift = settlement::fiscal(&h, &app, true).await?;
    valuation::exercise(&h, &app, &shift).await?;
    let (pending_val, pending_journal) = valuation::pending_transition(&h, &app, &shift).await?;
    let doc_status = h
        .request(
            &app,
            "/api/v1/seams/catering/status/FIFO",
            &Value::Null,
            "fifo-status",
            200,
            "",
        )
        .await?;
    assert_eq!(doc_status["status"], "POSTED");
    assert_eq!(doc_status["externalDocRef"], "FIFO");
    h.request(
        &app,
        "/api/v1/seams/catering/status/nonexistent-doc",
        &Value::Null,
        "missing-status",
        404,
        "aifina.resource.not_found",
    )
    .await?;
    catalog::isolation(&h).await?;
    drop(app);
    h.shutdown().await?;
    assert!(local(&root.join(DB), 9).is_err());
    let h = Host::open(root, DB, db.as_ref()).await?;
    let app = h.app(false).await?;
    settlement::restart(&h, &app, &shift).await?;
    valuation::after_restart_transition(&h, &app, &pending_val, &pending_journal).await?;
    valuation::replay(&h).await?;
    valuation::check(&h, true).await?;
    valuation::covers(&h).await?;
    drop(app);
    let gross=h.one("SELECT CAST(gross_minor AS TEXT) FROM bnk_acquiring_batch WHERE status='RECONCILED' AND settlement_date='2026-04-13' AND fee_gross_minor=366000 AND net_minor=19634000").await?;
    assert_eq!(gross, "20000000");
    h.shutdown().await?;
    settlement::cash_book(root, restaurant.as_ref(), gross.parse()?).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn encrypted_stock() -> Test {
    scenario(false).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routed_stock() -> Test {
    scenario(true).await
}
