//! Real PG19 roles, authenticated HTTP, and a fresh router after losing an acquire response.
#[path = "support/jwt_harness.rs"]
mod jwt_harness;
#[path = "support/pg_database.rs"]
mod pg_database;
#[path = "support/placement.rs"]
mod placement;
use aifina_api::{ApiConfig, ApiState, BearerSession};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{TenantCtx, canonicalize_jcs_string};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgEntitlementStore, PgLicensingConfig, PgPool,
    PgSemanticQuery, licensing::seat_lease_repo::with_seat_grant, metadata_database,
};
use aifina_testkit::license;
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const SEATS: &str = "/api/v1/licensing/seats";
const ACQUIRE: &str = "/api/v1/licensing/seats/acquire";
const WRITE: &str = "/api/v1/metadata/commands/org.direction.create";
const KID: &str = "axioma-lic-ed25519-2026-q4";

struct Host {
    app: Router,
    bus: Arc<PgCommandBus>,
    store: Arc<PgEntitlementStore>,
    pool: PgPool,
}

impl Host {
    async fn start(db: &pg_database::TestDatabase, c: &TenantCtx) -> Result<Self> {
        let pool = PgPool::connect(&db.dsn("aifina_runtime", "aifina_rt_pw")).await?;
        let router = placement::placement_in(&pool, &[c], "seats");
        let limiter = Arc::new(PerOrgTokenBucket::new());
        let mut keys = aifina_licensing::TrustedKeyRing::empty();
        keys.insert(KID, license::test_signing_key().verifying_key());
        let store = Arc::new(PgEntitlementStore::try_new(
            router.clone(),
            None,
            PgLicensingConfig {
                verifying_keys: keys,
                custom_schema_json: None,
                local_instance_id: None,
                local_hw_traits: None,
            },
        )?);
        let bus = Arc::new(
            PgCommandBus::new(router.clone(), limiter.clone())
                .with_entitlement_store(store.clone()),
        );
        let mut state = ApiState::with_pg_components(
            ApiConfig::default(),
            router.clone(),
            limiter,
            bus.clone(),
            Arc::new(PgSemanticQuery::new(router)),
            Default::default(),
        );
        state.entitlement_store = Some(store.clone());
        for role in ["instance_admin", "chief_accountant", "owner"] {
            state.authz.grant_role(
                UserRoleAssignment {
                    id: format!("asn_{role}"),
                    org_id: c.org_id.clone(),
                    user_id: c.actor_id.to_string(),
                    role_id: format!("builtin.{role}"),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "usr_root".into(),
                    grant_reason: "seat fixture".into(),
                },
                SodGovernanceMode::SoloFasttrack,
            )?;
            jwt_harness::on(&state).reg(
                role,
                BearerSession {
                    tenant_id: c.tenant_id.clone(),
                    org_id: c.org_id.clone(),
                    actor_id: c.actor_id.clone(),
                    actor_kind: c.actor_kind,
                    session_id: aifina_core::SessionId::generate(),
                    active_role_id: role.into(),
                    policy_epoch: 1,
                    staff_epoch: 1,
                    visible_direction_ids: "*".into(),
                    read_sensitive: true,
                },
            );
        }
        Ok(Self {
            app: jwt_harness::router(Arc::new(state)),
            bus,
            store,
            pool,
        })
    }

    async fn activate(&self, c: &TenantCtx, seq: i64, expired: bool) -> Result {
        let key = license::test_signing_key();
        let base: Value = serde_json::from_str(&license::signed_license_for_account(
            &key,
            c.tenant_id.as_str(),
            seq,
            "2029-12-31T23:59:59Z",
        )?)?;
        let mut p = base["envelope"]["payload"].clone();
        p["planeCTariffler"]["quotas"]["maxConcurrentSeats"] = json!(2);
        if expired {
            p["planeAInstance"]["leaseMode"] = json!("annual_subscription");
            p["planeAInstance"]["expiresAt"] = json!("2026-03-01T00:00:00Z");
        }
        let mut ring = aifina_licensing::versioned::TrustedKeyRing::empty();
        ring.insert(KID, key.verifying_key());
        let signed = aifina_licensing::versioned::axlic_issuer::sign_payload_value_as_axlic(
            KID, &key, &p, &ring,
        )?;
        self.bus
            .dispatch(
                c,
                cmd(
                    "lic.envelope.override",
                    json!({"envelope":serde_json::from_str::<Value>(&signed.envelope_jcs)?}),
                ),
            )
            .await?;
        Ok(())
    }

    async fn call(&self, path: &str, body: Value, grant: Option<&Value>) -> Result<(u16, Value)> {
        let role = if path.ends_with("/evict") {
            "instance_admin"
        } else if path == "/api/v1/ledger/month-close/run" {
            "owner"
        } else {
            "chief_accountant"
        };
        let mut req = if body.is_null() {
            Request::get(path)
        } else {
            Request::post(path)
        };
        if let Some(g) = grant {
            req = req.header("X-Seat-Grant", canonicalize_jcs_string(g)?);
        }
        let req = req
            .header("Authorization", format!("Bearer {role}"))
            .header("Content-Type", "application/json")
            .header(
                "Idempotency-Key",
                aifina_core::CommandReceiptId::generate().as_str(),
            )
            .body(if body.is_null() {
                Body::empty()
            } else {
                Body::from(canonicalize_jcs_string(&body)?)
            })?;
        let r = self.app.clone().oneshot(req).await?;
        let status = r.status().as_u16();
        if status >= 400 {
            assert_eq!(
                r.headers()["content-type"],
                "application/problem+json; charset=utf-8"
            );
        }
        let bytes = r.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    async fn acquire(&self, slot: &str) -> Result<(u16, Value)> {
        self.call(
            ACQUIRE,
            json!({"productCode":"aifina","clientKind":"kiosk_pos","executionContextId":slot}),
            None,
        )
        .await
    }

    async fn occupied(&self) -> Result {
        let (st, rows) = self.call(SEATS, Value::Null, None).await?;
        assert_eq!(st, 200, "{rows}");
        assert_eq!(rows.as_array().map(Vec::len), Some(2));
        assert_eq!(rows[0]["clientKind"], "kiosk_pos");
        assert!(rows[0].get("leaseToken").is_none());
        Ok(())
    }
}

fn cmd(key: &str, payload: Value) -> CommandEnvelope {
    CommandEnvelope {
        command_key: key.into(),
        payload,
        idempotency_key: aifina_core::CommandReceiptId::generate().to_string(),
    }
}

fn direction() -> Value {
    json!({"id":"dir_01J00000000000000000000521","name":"Operations"})
}

#[test]
fn admission_and_paid_completion() -> Result {
    // The full router and twelve month-close stages share one debug-build call stack.
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?
                .block_on(exercise_host())
                .map_err(|e| e.to_string())
        })?
        .join()
        .map_err(|_| "seat host panicked")??;
    Ok(())
}

async fn exercise_host() -> Result {
    let (db, admin) = pg_database::TestDatabase::create("seats", false).await?;
    let c = aifina_testkit::human_ctx("chief_accountant");
    aifina_store_pg::apply_data_plane_p23_migrations(&admin).await?;
    metadata_database::seed_pg_org_and_accounts(
        &admin,
        c.tenant_id.as_str(),
        c.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    aifina_store_pg::apply_data_plane_p26_licensing_migrations(&admin).await?;
    metadata_database::seed_pg_org_and_accounts(
        &admin,
        c.tenant_id.as_str(),
        aifina_core::OrgId::generate().as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    let first = Host::start(&db, &c).await?;
    first.activate(&c, 1, false).await?;
    let (st, stale) = first.acquire("desk").await?;
    assert_eq!(st, 200, "{stale}");
    assert_eq!(stale["fencingSeq"], 1);
    first.pool.close().await;
    drop(first);
    let h = Host::start(&db, &c).await?;
    let (st, mut grant) = h.acquire("desk").await?;
    assert_eq!(st, 200, "{grant}");
    assert_eq!(grant["fencingSeq"], 2);
    let (a, b, d, e, f) = tokio::join!(
        h.acquire("a"),
        h.acquire("b"),
        h.acquire("c"),
        h.acquire("d"),
        h.acquire("e")
    );
    let mut winners = vec![];
    for res in [a, b, d, e, f] {
        let (status, v) = res?;
        if status == 200 {
            winners.push(v);
        } else {
            assert_eq!(status, 429, "{v}");
            assert_eq!(v["code"], "SEAT_POOL_EXHAUSTED");
        }
    }
    assert_eq!(winners.len(), 1);
    h.occupied().await?;
    let stats:(i64,i32,i64)=sqlx::query_as("SELECT count(*),max(active_seats_after),(SELECT min(extract(epoch from expires_at-acquired_at))::bigint FROM lic_seat_leases WHERE fencing_seq=1) FROM lic_seat_audit_log").fetch_one(&admin).await?;
    assert_eq!(stats, (3, 2, 150));
    for (key, used, limit, ok) in [
        ("max_active_orgs", 2, 10, true),
        ("max_concurrent_seats", 2, 2, false),
        ("unknown", 0, 0, false),
    ] {
        let q = h.store.check_quota_for_org(&c, key, 1).await?;
        assert_eq!((q.used, q.limit, q.allowed), (used, limit, ok));
    }
    let special = h
        .bus
        .dispatch(&c, cmd("sibling.saga.step", json!({})))
        .await
        .err()
        .ok_or("special write without a lease")?;
    assert_eq!(
        (special.status, special.code.as_str()),
        (403, "SEAT_LEASE_INVALID")
    );
    for field in ["poolEpoch", "placementEpoch", "fencingSeq"] {
        let mut wrong = grant.clone();
        wrong[field] = json!(99);
        let err = with_seat_grant(
            Some(serde_json::from_value(wrong)?),
            h.bus.dispatch(&c, cmd("org.direction.create", direction())),
        )
        .await
        .err()
        .ok_or("bad fence")?;
        assert_eq!((err.status, err.code.as_str()), (403, "SEAT_LEASE_INVALID"));
    }
    let (st, problem) = h.call(WRITE, direction(), Some(&stale)).await?;
    assert_eq!(st, 403, "{problem}");
    assert_eq!(problem["code"], "SEAT_LEASE_INVALID");
    let (st, v) = h.call(WRITE, direction(), Some(&grant)).await?;
    assert_eq!(st, 201, "{v}");
    for seq in [3, 4] {
        let (status, next) = h.acquire("desk").await?;
        assert_eq!(status, 200, "{next}");
        assert_eq!(next["fencingSeq"], seq);
        grant = next;
    }
    let (st, v) = h.acquire("desk").await?;
    assert_eq!(st, 409);
    assert_eq!(v["code"], "SLOT_CONTESTED");
    let (st, v) = h
        .call(&format!("{SEATS}/heartbeat"), json!({}), Some(&grant))
        .await?;
    assert_eq!(st, 200, "{v}");
    assert!((30..=40).contains(&v["heartbeatAfterSec"].as_i64().ok_or("jitter")?));
    let (st, v) = h
        .call(&format!("{SEATS}/release"), json!({}), Some(&winners[0]))
        .await?;
    assert_eq!(st, 200, "{v}");
    assert_eq!(h.acquire("new").await?.0, 200);
    sqlx::query("UPDATE lic_seat_leases SET expires_at=now() WHERE execution_context_id='new'")
        .execute(&admin)
        .await?;
    assert_eq!(h.acquire("after-ttl").await?.0, 200);
    let (st, v) = h
        .call(
            &format!("{SEATS}/evict"),
            json!({"leaseId":grant["leaseId"]}),
            None,
        )
        .await?;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["clientGraceWindow"], 900);
    assert_eq!(v["released"], false);
    let (st, v) = h.call(WRITE, direction(), Some(&grant)).await?;
    assert_eq!(st, 403, "{v}");
    assert_eq!(v["code"], "SEAT_LEASE_INVALID");
    assert_eq!(h.acquire("replacement").await?.0, 429);
    let (st, v) = h
        .call(
            &format!("{SEATS}/evict"),
            json!({"leaseId":grant["leaseId"],"expectedFencingSeq":grant["fencingSeq"],"confirm":true}),
            None,
        )
        .await?;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["status"], "evicted");
    assert_eq!(v["released"], true);
    assert_eq!(h.acquire("replacement").await?.0, 200);
    h.occupied().await?;
    let other = aifina_testkit::human_ctx("chief_accountant");
    let scope = aifina_store_pg::TenantPrologueCtx::from_verified_tenant_ctx(&other, 1, false)?;
    let mut tx =
        aifina_store_pg::TenantTx::begin(&h.pool, aifina_store_pg::TenantTxPrologue::write(scope))
            .await?;
    let hidden:(i64,i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM lic_seat_pools),(SELECT count(*) FROM lic_seat_leases),(SELECT count(*) FROM lic_seat_audit_log)").fetch_one(tx.conn()).await?;
    assert_eq!(hidden, (0, 0, 0));
    let denied = sqlx::query("INSERT INTO lic_seat_pools(tenant_id,instance_id,product_code,max_concurrent_seats,slot_salt)
        VALUES($1,'another','core',1,'x')").bind(c.tenant_id.as_str()).execute(tx.conn()).await.err().ok_or("foreign tenant")?;
    assert_eq!(
        denied.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("42501")
    );
    tx.rollback().await?;
    prepare_close(&h, &admin, &c).await?;
    h.activate(&c, 2, true).await?;
    let (st, v) = h
        .call("/api/v1/org/entitlements", Value::Null, None)
        .await?;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["maxConcurrentSeats"], 2);
    let (st, problem) = h.call(WRITE, direction(), None).await?;
    assert_eq!(st, 402, "{problem}");
    assert_eq!(problem["code"], "axioma.license.read_only_grace_expired");
    let (st, denied) = h
        .call(
            "/api/v1/ledger/month-close/run",
            json!({"bookCode":"RSBU","postingPeriod":"2028-01","periodId":"2026-03"}),
            None,
        )
        .await?;
    assert_eq!(st, 403, "{denied}");
    assert_eq!(denied["code"], "SEAT_LEASE_INVALID");
    let (st, close) = h
        .call(
            "/api/v1/ledger/month-close/run",
            json!({"bookCode":"RSBU","postingPeriod":"2026-03"}),
            None,
        )
        .await?;
    assert_eq!(st, 201, "{close}");
    let epoch:i64=sqlx::query_scalar("SELECT license_admission_epoch FROM fin_month_close_run WHERE org_id=$1 AND posting_period='2026-03'").bind(c.org_id.as_str()).fetch_one(&admin).await?;
    assert_eq!(epoch, 2);
    Ok(())
}

#[test]
fn seat_contract() -> Result {
    let jcs = aifina_api::build_canonical_openapi_jcs();
    assert!(
        jcs == include_str!("../../../contracts/openapi/aifina-v1.openapi.json").trim_end(),
        "regenerate seat API contract"
    );
    let api: Value = serde_json::from_str(&jcs)?;
    for (path, verb) in [
        (SEATS, "get"),
        (ACQUIRE, "post"),
        ("/api/v1/licensing/seats/release", "post"),
        ("/api/v1/licensing/seats/evict", "post"),
        ("/api/v1/licensing/seats/heartbeat", "post"),
    ] {
        assert!(api["paths"][path][verb]["responses"]["200"].is_object());
    }
    Ok(())
}

async fn prepare_close(h: &Host, admin: &PgPool, c: &TenantCtx) -> Result {
    use aifina_testkit::month_close_fixtures::{
        close_elections_json, december_stage_data, seed_month_close_tax_pack_sql,
    };
    sqlx::raw_sql(sqlx::AssertSqlSafe(seed_month_close_tax_pack_sql()))
        .execute(admin)
        .await?;
    let mut setup = admin.begin().await?;
    sqlx::raw_sql("SET LOCAL session_replication_role = replica;
        INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
        VALUES ('cur_01J00000000000000000000002','RUB','643',2,'HALF_UP','HALF_UP',1000) ON CONFLICT (code) DO NOTHING;
        UPDATE core_organization SET functional_currency='RUB';
        INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
        SELECT id,'RSBU','2026-03','OPEN',1,'usr_01J00000000000000000000001',1000 FROM core_organization;").execute(&mut *setup).await?;
    setup.commit().await?;
    let (_, grant) = h.acquire("replacement").await?;
    let article = "art_01J00000000000000000000001";
    let mut stage = december_stage_data(
        "dir_01J00000000000000000000521",
        article,
        &Default::default(),
    );
    stage["deferredTaxObjects"] = json!([]);
    for (key, payload) in [
        (
            "coa.profile.bootstrap",
            json!({"profileJcs":include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json"),"currency":"RUB","effectiveOn":"2024-01-01"}),
        ),
        (
            "org.article.create",
            json!({"id":article,"name":"Costs","articleKind":"PNL_REV","nuDeductibleMode":"DEDUCTIBLE_100","isSensitive":false}),
        ),
        (
            "ledger.month_close.policy.configure",
            json!({"effectiveOn":"2026-03-31","elections":close_elections_json()}),
        ),
        (
            "ledger.month_close.inputs.set",
            json!({"bookCode":"RSBU","postingPeriod":"2026-03","stageData":stage}),
        ),
    ] {
        with_seat_grant(
            Some(serde_json::from_value(grant.clone())?),
            h.bus.dispatch(c, cmd(key, payload)),
        )
        .await
        .map_err(|e| format!("{key}: {e:?}"))?;
    }
    Ok(())
}
