use super::active_grant;
use crate::{ApiConfig, ApiState, BearerSession};
use aifina_authz::{
    AbacContext, DecisionEffect, Pdp, PersonaId, PersonaRoleRegistry, ScopeCheckStage,
    SodGovernanceMode, SubjectSnapshot, UserRoleAssignment,
};
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, PrefixedUlid, SessionId, TenantCtx,
    canonicalize_jcs_string,
};
use aifina_ports::{CommandBus, CommandEnvelope, licensing::seat_lease::SeatLeaseGrant};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, postgres::PgPoolOptions};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    PG19_SDK_BASELINE_TABLES_RLS_SQL, PerOrgTokenBucket, PgCommandBus, PgEntitlementStore,
    PgLicensingConfig, PgPool, PgSemanticQuery, PlacementFreezeState, PlacementRouter, PodRoute,
    PodTierKind, TenantPrologueCtx, metadata_database, tenant_tx::begin_write_tx,
};
use aifina_testkit::{TestPg19, license, primary_posting_scenario};
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SEATS: &str = "/api/v1/licensing/seats";
const ACQUIRE: &str = "/api/v1/licensing/seats/acquire";
const HEARTBEAT: &str = "/api/v1/licensing/seats/heartbeat";
const RELEASE: &str = "/api/v1/licensing/seats/release";
const EVICT: &str = "/api/v1/licensing/seats/evict";
const PRIMARY_ROOT: &str = "/api/v1/docs/primary";
const KID: &str = "axioma-lic-ed25519-2026-q4";
const ADMIN_PW: &str = "seat_s06a_admin";
const CLUSTER_INIT: &str =
    include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");
const ROLE_PASSWORDS: &str = "ALTER ROLE aifina_migrator WITH PASSWORD 'aifina_mig_pw';
    ALTER ROLE aifina_runtime WITH PASSWORD 'aifina_rt_pw';
    ALTER ROLE aifina_worker WITH PASSWORD 'aifina_wrk_pw';
    ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_pw';
    ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rep_pw';";

fn sample_grant(expires_at_secs: i64) -> SeatLeaseGrant {
    SeatLeaseGrant {
        lease_id: PrefixedUlid::parse_with_prefix("lse", "lse_01J00000000000000000000001")
            .expect("valid lse id"),
        lease_token: "token-abc".to_owned(),
        fencing_seq: 1,
        pool_epoch: 1,
        placement_epoch: 1,
        heartbeat_after_sec: 30,
        expires_at_secs,
    }
}

#[test]
fn seat_grant_expiry_boundary_enforced() {
    let now = 1_800_000_000;
    assert!(active_grant(None, now).is_none());
    assert!(active_grant(Some(sample_grant(now - 1)), now).is_none());
    assert!(active_grant(Some(sample_grant(now)), now).is_none());
    assert!(active_grant(Some(sample_grant(now + 1)), now).is_some());
}

fn wall_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn cmd(key: &str, payload: Value) -> CommandEnvelope {
    CommandEnvelope {
        command_key: key.into(),
        payload,
        idempotency_key: CommandReceiptId::generate().to_string(),
    }
}

struct SeatHost {
    app: Router,
    state: Arc<ApiState>,
    bus: Arc<PgCommandBus>,
    pool: PgPool,
    base_ctx: TenantCtx,
}

impl SeatHost {
    async fn start(pg: &TestPg19, db_name: &str, base_ctx: &TenantCtx) -> TestResult<Self> {
        let pool = PgPool::connect(&pg.dsn(db_name, "aifina_runtime", "aifina_rt_pw")).await?;
        let router = Arc::new(PlacementRouter::new_empty());
        router.register_pod_pools(db_name, pool.clone(), pool.clone());
        router.seed_l1_route(PodRoute {
            org_id: base_ctx.org_id.to_string(),
            pod_id: db_name.into(),
            db_name: db_name.into(),
            tier_kind: PodTierKind::DedicatedDb,
            placement_epoch: 1,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: pool.clone(),
            ro_pool: pool.clone(),
        });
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
        state.entitlement_store = Some(store);
        let state = Arc::new(state);
        let app = crate::build_router(Arc::clone(&state));
        Ok(Self {
            app,
            state,
            bus,
            pool,
            base_ctx: base_ctx.clone(),
        })
    }

    fn register_actor(
        &self,
        token: &str,
        actor_id: &ActorId,
        role: &str,
        visible_direction_ids: &str,
    ) -> TestResult {
        self.state.authz.grant_role(
            UserRoleAssignment {
                id: format!("asn_{token}_{role}"),
                org_id: self.base_ctx.org_id.clone(),
                user_id: actor_id.to_string(),
                role_id: format!("builtin.{role}"),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".into(),
                grant_reason: "s06a fixture".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
        self.state.register_bearer_session(
            token,
            BearerSession {
                tenant_id: self.base_ctx.tenant_id.clone(),
                org_id: self.base_ctx.org_id.clone(),
                actor_id: actor_id.clone(),
                actor_kind: ActorKind::Human,
                session_id: SessionId::generate(),
                active_role_id: role.into(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: visible_direction_ids.into(),
                read_sensitive: true,
            },
        );
        Ok(())
    }

    async fn activate_license(&self, max_seats: u32) -> TestResult {
        let key = license::test_signing_key();
        let base: Value = serde_json::from_str(&license::signed_license_for_account(
            &key,
            self.base_ctx.tenant_id.as_str(),
            1,
            "2029-12-31T23:59:59Z",
        )?)?;
        let mut payload = base["envelope"]["payload"].clone();
        payload["planeCTariffler"]["quotas"]["maxConcurrentSeats"] = json!(max_seats);
        let mut ring = aifina_licensing::versioned::TrustedKeyRing::empty();
        ring.insert(KID, key.verifying_key());
        let signed = aifina_licensing::versioned::axlic_issuer::sign_payload_value_as_axlic(
            KID, &key, &payload, &ring,
        )?;
        self.bus
            .dispatch(
                &self.base_ctx,
                cmd(
                    "lic.envelope.override",
                    json!({"envelope": serde_json::from_str::<Value>(&signed.envelope_jcs)?}),
                ),
            )
            .await?;
        Ok(())
    }

    async fn call(
        &self,
        token: &str,
        path: &str,
        body: Value,
        grant: Option<&Value>,
        idempotency_key: Option<&str>,
    ) -> TestResult<(u16, bool, Value)> {
        let mut req = if body.is_null() {
            Request::get(path)
        } else {
            Request::post(path)
        };
        if let Some(g) = grant {
            req = req.header("X-Seat-Grant", canonicalize_jcs_string(g)?);
        }
        let idem = idempotency_key
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| CommandReceiptId::generate().to_string());
        let req = req
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", idem)
            .body(if body.is_null() {
                Body::empty()
            } else {
                Body::from(canonicalize_jcs_string(&body)?)
            })?;
        let resp = self.app.clone().oneshot(req).await?;
        let status = resp.status().as_u16();
        let replayed = resp
            .headers()
            .get("X-Idempotency-Replayed")
            .and_then(|v| v.to_str().ok())
            == Some("true");
        let bytes = resp.into_body().collect().await?.to_bytes();
        Ok((status, replayed, serde_json::from_slice(&bytes)?))
    }

    async fn acquire(&self, token: &str, slot: &str) -> TestResult<(u16, Value)> {
        let (st, _, v) = self
            .call(
                token,
                ACQUIRE,
                json!({
                    "productCode": "aifina",
                    "clientKind": "web_browser",
                    "executionContextId": slot
                }),
                None,
                None,
            )
            .await?;
        Ok((st, v))
    }
}

async fn posted_docs(admin: &PgPool, org_id: &str) -> TestResult<i64> {
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM doc_header WHERE org_id = $1 AND status = 'POSTED'",
    )
    .bind(org_id)
    .fetch_one(admin)
    .await?;
    Ok(count)
}

#[test]
fn seat_lease_write_admission_and_y5_lifecycle() -> TestResult {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?
                .block_on(run_y5_lifecycle())
                .map_err(|e| e.to_string())
        })?
        .join()
        .map_err(|_| "seat lifecycle test panicked")??;
    Ok(())
}

async fn run_y5_lifecycle() -> TestResult {
    let pg = TestPg19::start("seat_s06a", "postgres", ADMIN_PW)?;
    let db_name = "seat_s06a_db";
    let root = PgPool::connect(&pg.dsn("postgres", "postgres", ADMIN_PW)).await?;
    sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE {db_name}")))
        .execute(&root)
        .await?;
    root.close().await;

    let admin = PgPoolOptions::new()
        .max_connections(8)
        .connect(&pg.dsn(db_name, "postgres", ADMIN_PW))
        .await?;
    for ddl in [
        CLUSTER_INIT,
        ROLE_PASSWORDS,
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        PG19_SDK_BASELINE_TABLES_RLS_SQL,
        DATA_PLANE_IDEMPOTENCY_DDL_SQL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(ddl)).execute(&admin).await?;
    }
    metadata_database::apply_dp_ddl(&admin).await?;
    aifina_store_pg::apply_data_plane_p23_migrations(&admin).await?;
    aifina_store_pg::apply_data_plane_p26_licensing_migrations(&admin).await?;

    let base_ctx = aifina_testkit::human_ctx("chief_accountant");
    metadata_database::seed_pg_org_and_accounts(
        &admin,
        base_ctx.tenant_id.as_str(),
        base_ctx.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    let mut seed_tx = begin_write_tx(
        &admin,
        &TenantPrologueCtx::from_verified_tenant_ctx(&base_ctx, 1, false)?,
    )
    .await?;
    sqlx::raw_sql(AssertSqlSafe(format!(
        "{} UPDATE core_organization SET functional_currency = 'RUB' WHERE id = '{}';",
        primary_posting_scenario::evidence::seed(&base_ctx.org_id),
        base_ctx.org_id
    )))
    .execute(seed_tx.conn())
    .await?;
    seed_tx.commit().await?;

    let host = SeatHost::start(&pg, db_name, &base_ctx).await?;
    host.activate_license(2).await?;

    let actor_1 = base_ctx.actor_id.clone();
    let actor_2 = ActorId::generate();
    let actor_3 = ActorId::generate();
    let actor_admin = ActorId::generate();
    host.register_actor("acc1", &actor_1, "chief_accountant", "*")?;
    host.register_actor("acc2", &actor_2, "chief_accountant", "*")?;
    host.register_actor("acc3", &actor_3, "chief_accountant", "*")?;
    host.register_actor("admin", &actor_admin, "instance_admin", "*")?;

    // 1. Acquire, heartbeat, participant isolation, and release.
    let (st, grant_1) = host.acquire("acc1", "profile-1").await?;
    assert_eq!(st, 200, "{grant_1}");
    assert_eq!(grant_1["fencingSeq"], 1);
    let (st, _, grant_1_hb) = host
        .call("acc1", HEARTBEAT, json!({}), Some(&grant_1), None)
        .await?;
    assert_eq!(st, 200, "{grant_1_hb}");
    assert!(
        grant_1_hb["expiresAtSecs"].as_i64().unwrap_or(0)
            >= grant_1["expiresAtSecs"].as_i64().unwrap_or(0)
    );
    // Another participant cannot heartbeat or release actor_1's lease.
    for path in [HEARTBEAT, RELEASE] {
        let (st, _, err) = host
            .call("acc2", path, json!({}), Some(&grant_1_hb), None)
            .await?;
        assert_eq!(
            (st, err["code"].as_str()),
            (403, Some("SEAT_LEASE_INVALID"))
        );
    }

    // Seed draft primary document using actor_1's valid seat grant.
    let create_body = primary_posting_scenario::draft()?.body;
    let (st, _, created) = host
        .call("acc1", PRIMARY_ROOT, create_body, Some(&grant_1_hb), None)
        .await?;
    assert_eq!(st, 201, "{created}");
    let doc_path = format!("{PRIMARY_ROOT}/{}", primary_posting_scenario::DOC);
    let post_path = format!("{doc_path}/post");
    let mut post_body = primary_posting_scenario::stock()?.body;
    post_body.as_object_mut().ok_or("object")?.remove("docId");
    assert_eq!(posted_docs(&admin, base_ctx.org_id.as_str()).await?, 0);

    // Release and verify released grant cannot heartbeat or post.
    let (st, _, rel) = host
        .call("acc1", RELEASE, json!({}), Some(&grant_1_hb), None)
        .await?;
    assert_eq!((st, rel["released"].as_bool()), (200, Some(true)));
    let (st, _, err) = host
        .call(
            "acc1",
            &post_path,
            post_body.clone(),
            Some(&grant_1_hb),
            None,
        )
        .await?;
    assert_eq!(
        (st, err["code"].as_str()),
        (403, Some("SEAT_LEASE_INVALID"))
    );
    assert_eq!(posted_docs(&admin, base_ctx.org_id.as_str()).await?, 0);

    // 2. Expired X-Seat-Grant header (even while DB row is active) + stale generation + 409 conflict.
    let (st, grant_v1) = host.acquire("acc1", "profile-1").await?;
    assert_eq!(st, 200, "{grant_v1}");
    let mut expired_hdr = grant_v1.clone();
    expired_hdr["expiresAtSecs"] = json!(wall_now_secs());
    let (st, _, err) = host
        .call(
            "acc1",
            &post_path,
            post_body.clone(),
            Some(&expired_hdr),
            None,
        )
        .await?;
    assert_eq!(
        (st, err["code"].as_str()),
        (403, Some("SEAT_LEASE_INVALID"))
    );
    let (st, _, err) = host
        .call("acc1", HEARTBEAT, json!({}), Some(&expired_hdr), None)
        .await?;
    assert_eq!(
        (st, err["code"].as_str()),
        (403, Some("SEAT_LEASE_INVALID"))
    );
    assert_eq!(posted_docs(&admin, base_ctx.org_id.as_str()).await?, 0);

    // Takeover bumps fencingSeq (1 -> 2 -> 3 -> 4), 4th takeover -> 409 SLOT_CONTESTED, stale v1 -> 403.
    let mut current_grant = grant_v1.clone();
    for expected_seq in [2, 3, 4] {
        let (st, next) = host.acquire("acc1", "profile-1").await?;
        assert_eq!((st, next["fencingSeq"].as_i64()), (200, Some(expected_seq)));
        current_grant = next;
    }
    let (st, contested) = host.acquire("acc1", "profile-1").await?;
    assert_eq!(
        (st, contested["code"].as_str()),
        (409, Some("SLOT_CONTESTED"))
    );
    let (st, _, err) = host
        .call("acc1", &post_path, post_body.clone(), Some(&grant_v1), None)
        .await?;
    assert_eq!(
        (st, err["code"].as_str()),
        (403, Some("SEAT_LEASE_INVALID"))
    );
    assert_eq!(posted_docs(&admin, base_ctx.org_id.as_str()).await?, 0);

    // DB TTL expiry rejects both write and heartbeat.
    sqlx::query(
        "UPDATE lic_seat_leases SET expires_at = now() - interval '1 second' WHERE lease_id = $1",
    )
    .bind(current_grant["leaseId"].as_str().ok_or("leaseId")?)
    .execute(&admin)
    .await?;
    let (st, _, err) = host
        .call(
            "acc1",
            &post_path,
            post_body.clone(),
            Some(&current_grant),
            None,
        )
        .await?;
    assert_eq!(
        (st, err["code"].as_str()),
        (403, Some("SEAT_LEASE_INVALID"))
    );
    let (st, _, err) = host
        .call("acc1", HEARTBEAT, json!({}), Some(&current_grant), None)
        .await?;
    assert_eq!(
        (st, err["code"].as_str()),
        (403, Some("SEAT_LEASE_INVALID"))
    );
    assert_eq!(posted_docs(&admin, base_ctx.org_id.as_str()).await?, 0);

    // 3. Role switch between read and commit + C07 direction scope: new grant does NOT replace role.
    let (st, grant_role_test) = host.acquire("acc1", "profile-role").await?;
    assert_eq!(st, 200, "{grant_role_test}");
    let (st, _, _) = host
        .call("acc1", &doc_path, Value::Null, None, None)
        .await?;
    assert_eq!(st, 200);
    // Switch actor_1 to read-only CFO persona (has doc.primary.read, lacks doc.primary.post).
    let dir_allowed = "dir_01J00000000000000000000001";
    let dir_other = "dir_01J00000000000000000000002";
    host.register_actor("acc1_cfo", &actor_1, "cfo", dir_allowed)?;
    let (st, grant_cfo) = host.acquire("acc1_cfo", "profile-cfo").await?;
    assert_eq!(st, 200, "{grant_cfo}");
    let (st, _, err) = host
        .call(
            "acc1_cfo",
            &post_path,
            post_body.clone(),
            Some(&grant_cfo),
            None,
        )
        .await?;
    assert_eq!(st, 403, "{err}");
    assert_ne!(err["code"].as_str(), Some("SEAT_LEASE_INVALID"));
    assert_eq!(posted_docs(&admin, base_ctx.org_id.as_str()).await?, 0);
    // C07 PDP check: restricted direction scope rejects write commit without matching direction.
    let mut reg = PersonaRoleRegistry::with_seeded_builtins();
    let now = wall_now_secs();
    reg.grant_role_to_user(
        UserRoleAssignment {
            id: "asn_c07_check".into(),
            org_id: base_ctx.org_id.clone(),
            user_id: actor_1.to_string(),
            role_id: "builtin.chief_accountant".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "usr_root".into(),
            grant_reason: "s06a c07 check".into(),
        },
        |_| Ok(()),
    )?;
    reg.activate_persona(
        &base_ctx.org_id,
        actor_1.as_str(),
        PersonaId::ChiefAccountant,
        now,
    )?;
    let c07_snapshot = SubjectSnapshot::compile(
        &reg,
        &base_ctx.org_id,
        actor_1.as_str(),
        ActorKind::Human,
        false,
        PersonaId::ChiefAccountant,
        vec![dir_allowed.into()],
        Default::default(),
        now,
    )?;
    let mut scoped_ctx = base_ctx.clone();
    scoped_ctx.visible_direction_ids = dir_allowed.into();
    scoped_ctx.policy_epoch = reg.rules_version(&base_ctx.org_id);
    let c07_verdict = Pdp.evaluate_for_context(
        &reg,
        &scoped_ctx,
        &c07_snapshot,
        ScopeCheckStage::WriteCommit,
        "doc.primary.post",
        &AbacContext {
            resource_direction_id: Some(dir_other.into()),
            ..Default::default()
        },
        now,
    );
    assert_eq!(
        c07_verdict.effect,
        DecisionEffect::Deny,
        "C07 must deny cross-direction write"
    );
    // Release temporary seats before Y5.
    let _ = host
        .call("acc1", RELEASE, json!({}), Some(&grant_role_test), None)
        .await?;
    let _ = host
        .call("acc1_cfo", RELEASE, json!({}), Some(&grant_cfo), None)
        .await?;

    // 4. Y5: 2/2 seats occupied -> 3rd client gets 429 on acquire, still reads document without seat,
    //    admin evicts 1st seat -> old client blocked (403, 0 posted) -> 3rd acquires, posts ONCE,
    //    idempotent replay keeps 1 posted doc, re-read confirms POSTED.
    let (st, g1) = host.acquire("acc1", "y5-slot-1").await?;
    assert_eq!(st, 200, "{g1}");
    let (st, g2) = host.acquire("acc2", "y5-slot-2").await?;
    assert_eq!(st, 200, "{g2}");
    let (st, exhausted) = host.acquire("acc3", "y5-slot-3").await?;
    assert_eq!(
        (st, exhausted["code"].as_str()),
        (429, Some("SEAT_POOL_EXHAUSTED"))
    );
    // 3rd client inspects active seats (sees expiresAtSecs, no leaseToken) and reads document without seat.
    let (st, _, seats) = host.call("acc3", SEATS, Value::Null, None, None).await?;
    assert_eq!(st, 200, "{seats}");
    let seat_rows = seats.as_array().ok_or("seats array")?;
    assert_eq!(seat_rows.len(), 2);
    assert!(
        seat_rows
            .iter()
            .all(|r| r["expiresAtSecs"].is_i64() && r.get("leaseToken").is_none())
    );
    let (st, _, doc_view) = host
        .call("acc3", &doc_path, Value::Null, None, None)
        .await?;
    assert_eq!(st, 200, "{doc_view}");
    // 3rd client cannot post without a seat grant.
    let (st, _, err) = host
        .call("acc3", &post_path, post_body.clone(), None, None)
        .await?;
    assert_eq!(
        (st, err["code"].as_str()),
        (403, Some("SEAT_LEASE_INVALID"))
    );
    assert_eq!(posted_docs(&admin, base_ctx.org_id.as_str()).await?, 0);
    // Non-admin cannot evict.
    let (st, _, err) = host
        .call("acc3", EVICT, json!({"leaseId": g1["leaseId"]}), None, None)
        .await?;
    assert_eq!(
        (st, err["code"].as_str()),
        (403, Some("SEAT_LEASE_INVALID"))
    );
    // Instance admin evicts acc1's lease -> soft_evict_pending revokes write admission immediately,
    // but does NOT free the slot until confirmed (S07a).
    let (st, _, evicted) = host
        .call(
            "admin",
            EVICT,
            json!({"leaseId": g1["leaseId"]}),
            None,
            None,
        )
        .await?;
    assert_eq!(
        (
            st,
            evicted["status"].as_str(),
            evicted["released"].as_bool()
        ),
        (200, Some("soft_evict_pending"), Some(false))
    );
    // Evicted acc1 cannot write.
    let (st, _, err) = host
        .call("acc1", &post_path, post_body.clone(), Some(&g1), None)
        .await?;
    assert_eq!(
        (st, err["code"].as_str()),
        (403, Some("SEAT_LEASE_INVALID"))
    );
    assert_eq!(posted_docs(&admin, base_ctx.org_id.as_str()).await?, 0);
    // While soft_evict_pending, 3rd client STILL gets 429 SEAT_POOL_EXHAUSTED.
    let (st, still_full) = host.acquire("acc3", "y5-slot-3").await?;
    assert_eq!(
        (st, still_full["code"].as_str()),
        (429, Some("SEAT_POOL_EXHAUSTED"))
    );
    // Admin confirms eviction with expectedFencingSeq -> slot is now freed.
    let (st, _, confirmed) = host
        .call(
            "admin",
            EVICT,
            json!({"leaseId": g1["leaseId"], "expectedFencingSeq": g1["fencingSeq"], "confirm": true}),
            None,
            None,
        )
        .await?;
    assert_eq!(
        (
            st,
            confirmed["status"].as_str(),
            confirmed["released"].as_bool()
        ),
        (200, Some("evicted"), Some(true))
    );

    // 3rd client acquires freed slot, posts document ONCE, replays idempotently, re-reads POSTED.
    let (st, g3) = host.acquire("acc3", "y5-slot-3").await?;
    assert_eq!(st, 200, "{g3}");
    let post_idem = "s06a-y5-post-once";
    let (st, replayed, posted) = host
        .call(
            "acc3",
            &post_path,
            post_body.clone(),
            Some(&g3),
            Some(post_idem),
        )
        .await?;
    assert_eq!((st, replayed), (200, false), "{posted}");
    assert_eq!(posted_docs(&admin, base_ctx.org_id.as_str()).await?, 1);
    let (st, replayed, replay_body) = host
        .call("acc3", &post_path, post_body, Some(&g3), Some(post_idem))
        .await?;
    assert_eq!((st, replayed, replay_body), (200, true, posted));
    assert_eq!(posted_docs(&admin, base_ctx.org_id.as_str()).await?, 1);
    let (st, _, reread) = host
        .call("acc3", &doc_path, Value::Null, None, None)
        .await?;
    assert_eq!(st, 200, "{reread}");
    assert_eq!(
        reread["data"]["header"]["id"],
        primary_posting_scenario::DOC,
        "{reread}"
    );
    assert_eq!(posted_docs(&admin, base_ctx.org_id.as_str()).await?, 1);

    // 5. Recovery check: release acc3, simulate unknown acquire outcome on acc2 (check active -> takeover).
    let (st, _, _) = host
        .call("acc3", RELEASE, json!({}), Some(&g3), None)
        .await?;
    assert_eq!(st, 200);
    let (st, _, active_before) = host.call("acc2", SEATS, Value::Null, None, None).await?;
    assert_eq!(st, 200);
    assert_eq!(active_before.as_array().map(Vec::len), Some(1));
    let (st, g2_recovered) = host.acquire("acc2", "y5-slot-2").await?;
    assert_eq!((st, g2_recovered["fencingSeq"].as_i64()), (200, Some(2)));
    let (st, _, active_after) = host.call("acc2", SEATS, Value::Null, None, None).await?;
    assert_eq!((st, active_after.as_array().map(Vec::len)), (200, Some(1)));
    // Old lost generation g2 (fencingSeq=1) cannot heartbeat or write.
    let (st, _, err) = host
        .call("acc2", HEARTBEAT, json!({}), Some(&g2), None)
        .await?;
    assert_eq!(
        (st, err["code"].as_str()),
        (403, Some("SEAT_LEASE_INVALID"))
    );

    host.pool.close().await;
    admin.close().await;
    Ok(())
}
