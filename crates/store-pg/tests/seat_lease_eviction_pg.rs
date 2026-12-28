//! PG19 integration tests for seat lease eviction confirmation, soft_evict_pending occupancy,
//! transaction abort/commit recovery, concurrent evict-vs-write fencing, and E4.2/last-seat.

#[expect(
    unreachable_pub,
    reason = "reuse crate metadata_database helper in standalone integration test"
)]
#[path = "../src/metadata_database.rs"]
mod metadata_database;
#[path = "support/pg_databases.rs"]
mod pg_databases;

use aifina_core::{ActorId, ActorKind, CommandReceiptId, PrefixedUlid, TenantCtx};
use pg_databases::TestDatabases;
use aifina_ports::{
    CommandBus, CommandEnvelope, QueryRequest, SemanticQuery, licensing::seat_lease::SeatLeaseGrant,
};
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use std::sync::Arc;
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgEntitlementStore, PgLicensingConfig, PgPool,
    PgSemanticQuery, PlacementFreezeState, PlacementRouter, PodRoute, PodTierKind,
    TenantPrologueCtx, TenantTx, TenantTxPrologue,
    licensing::seat_lease_repo::{evict_seat_in_tx, with_seat_grant},
};
use aifina_testkit::license;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const KID: &str = "axioma-lic-ed25519-2026-q4";

struct SeatPgFixture {
    bus: Arc<PgCommandBus>,
    query: Arc<PgSemanticQuery>,
    store: Arc<PgEntitlementStore>,
    runtime_pool: PgPool,
    admin_pool: PgPool,
    base_ctx: TenantCtx,
}

async fn init_seat_schema(pool: &PgPool) -> Result<(), String> {
    metadata_database::apply_dp_ddl(pool).await?;
    aifina_store_pg::apply_data_plane_p26_licensing_migrations(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

impl SeatPgFixture {
    async fn start(db_name: &'static str, max_seats: u32) -> TestResult<Self> {
        let dbs = TestDatabases::create("seat_evict", db_name, None, init_seat_schema).await?;
        let db = dbs.src_db;

        let admin_pool = dbs.superuser(db).await?;
        let base_ctx = aifina_testkit::human_ctx("chief_accountant");
        metadata_database::seed_pg_org_and_accounts(
            &admin_pool,
            base_ctx.tenant_id.as_str(),
            base_ctx.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;

        let runtime_pool = PgPoolOptions::new()
            .max_connections(16)
            .connect(&dbs.dsn(db, "aifina_runtime", "aifina_rt_pw"))
            .await?;

        let router = Arc::new(PlacementRouter::new_empty());
        router.register_pod_pools(db, runtime_pool.clone(), runtime_pool.clone());
        router.seed_l1_route(PodRoute {
            org_id: base_ctx.org_id.to_string(),
            pod_id: db.into(),
            db_name: db.into(),
            tier_kind: PodTierKind::DedicatedDb,
            placement_epoch: 1,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: runtime_pool.clone(),
            ro_pool: runtime_pool.clone(),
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
            PgCommandBus::new(router.clone(), limiter).with_entitlement_store(store.clone()),
        );
        let query = Arc::new(PgSemanticQuery::new(router));

        let fixture = Self {
            bus,
            query,
            store,
            runtime_pool,
            admin_pool,
            base_ctx,
        };
        fixture.activate_license(max_seats).await?;
        Ok(fixture)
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

    fn ctx_for(&self, actor_id: ActorId, role: &str, actor_kind: ActorKind) -> TenantCtx {
        let mut c = self.base_ctx.clone();
        c.actor_id = actor_id;
        c.active_role_id = role.into();
        c.actor_kind = actor_kind;
        c
    }

    async fn acquire(
        &self,
        ctx: &TenantCtx,
        slot: &str,
    ) -> Result<SeatLeaseGrant, aifina_core::ProblemDetails> {
        let receipt = self
            .bus
            .dispatch(
                ctx,
                cmd(
                    "lic.seat.acquire",
                    json!({
                        "productCode": "aifina",
                        "clientKind": "web_browser",
                        "executionContextId": slot
                    }),
                ),
            )
            .await?;
        serde_json::from_value(receipt.data).map_err(|e| {
            aifina_core::ProblemDetails::from_code(
                "aifina.test.invalid_grant",
                format!("invalid SeatLeaseGrant JSON: {e}"),
            )
            .with_status(500)
        })
    }

    async fn active_seats(&self, ctx: &TenantCtx) -> TestResult<Vec<Value>> {
        let page = self
            .query
            .execute(
                ctx,
                QueryRequest {
                    view_key: "lic.seats.active".into(),
                    filters: json!({}),
                    limit: 100,
                    cursor: None,
                },
            )
            .await?;
        Ok(page.data.as_array().cloned().unwrap_or_default())
    }

    async fn write_direction(
        &self,
        ctx: &TenantCtx,
        grant: &SeatLeaseGrant,
        dir_id: &str,
        name: &str,
    ) -> Result<aifina_ports::CommandReceipt, aifina_core::ProblemDetails> {
        with_seat_grant(
            Some(grant.clone()),
            self.bus.dispatch(
                ctx,
                cmd("org.direction.create", json!({"id": dir_id, "name": name})),
            ),
        )
        .await
    }

    async fn close(self) {
        self.runtime_pool.close().await;
        self.admin_pool.close().await;
    }
}

fn cmd(key: &str, payload: Value) -> CommandEnvelope {
    CommandEnvelope {
        command_key: key.into(),
        payload,
        idempotency_key: CommandReceiptId::generate().to_string(),
    }
}

#[tokio::test]
async fn seat_evict_confirmation_fencing_and_tx_recovery() -> TestResult {
    let fx = SeatPgFixture::start("seat_evict_confirm_db", 2).await?;
    let acc1 = fx.ctx_for(ActorId::generate(), "chief_accountant", ActorKind::Human);
    let acc2 = fx.ctx_for(ActorId::generate(), "chief_accountant", ActorKind::Human);
    let acc3 = fx.ctx_for(ActorId::generate(), "chief_accountant", ActorKind::Human);
    let admin = fx.ctx_for(ActorId::generate(), "instance_admin", ActorKind::Human);
    let svc_admin = fx.ctx_for(ActorId::generate(), "instance_admin", ActorKind::Service);

    // 1. Occupy 2/2 seats; 3rd client gets 429 SEAT_POOL_EXHAUSTED.
    let g1 = fx.acquire(&acc1, "slot-1").await?;
    let g2 = fx.acquire(&acc2, "slot-2").await?;
    assert_eq!(g1.fencing_seq, 1);
    assert_eq!(g2.fencing_seq, 1);
    assert_eq!(fx.active_seats(&acc3).await?.len(), 2);
    let quota = fx
        .store
        .check_quota_for_org(&acc3, "max_concurrent_seats", 1)
        .await?;
    assert_eq!((quota.used, quota.limit, quota.allowed), (2, 2, false));
    let exhausted = fx
        .acquire(&acc3, "slot-3")
        .await
        .err()
        .ok_or("expected 429")?;
    assert_eq!(
        (exhausted.status, exhausted.code.as_str()),
        (429, "SEAT_POOL_EXHAUSTED")
    );

    // 2. Unauthorized callers (non-admin, service actor, foreign tenant) cannot evict.
    for (bad_ctx, confirm) in [
        (&acc3, false),
        (&acc3, true),
        (&svc_admin, false),
        (&svc_admin, true),
    ] {
        let err = fx
            .bus
            .dispatch(
                bad_ctx,
                cmd(
                    "lic.seat.evict",
                    json!({"leaseId": g1.lease_id.as_str(), "expectedFencingSeq": 1, "confirm": confirm}),
                ),
            )
            .await
            .err()
            .ok_or("expected 403 for unauthorized evict")?;
        assert_eq!((err.status, err.code.as_str()), (403, "SEAT_LEASE_INVALID"));
    }
    // Foreign tenant cannot see or evict g1 (RLS + tenant_id fence).
    let mut foreign_admin = aifina_testkit::human_ctx("instance_admin");
    foreign_admin.org_id = fx.base_ctx.org_id.clone();
    let foreign_err = fx
        .bus
        .dispatch(
            &foreign_admin,
            cmd(
                "lic.seat.evict",
                json!({"leaseId": g1.lease_id.as_str(), "expectedFencingSeq": 1, "confirm": true}),
            ),
        )
        .await
        .err()
        .ok_or("expected 403 for foreign tenant evict")?;
    assert_eq!(
        (foreign_err.status, foreign_err.code.as_str()),
        (403, "SEAT_LEASE_INVALID")
    );
    assert_eq!(fx.active_seats(&foreign_admin).await?.len(), 0);
    assert_eq!(fx.active_seats(&admin).await?.len(), 2);

    // 3. Stale expectedFencingSeq is rejected with 409 SEAT_FENCING_MISMATCH without mutating occupancy.
    for confirm in [false, true] {
        let mismatch = fx
            .bus
            .dispatch(
                &admin,
                cmd(
                    "lic.seat.evict",
                    json!({"leaseId": g1.lease_id.as_str(), "expectedFencingSeq": 99, "confirm": confirm}),
                ),
            )
            .await
            .err()
            .ok_or("expected 409 on stale fencingSeq")?;
        assert_eq!(
            (mismatch.status, mismatch.code.as_str()),
            (409, "SEAT_FENCING_MISMATCH")
        );
    }
    // acc1 is still active and can write.
    let ok_write = fx
        .write_direction(&acc1, &g1, "dir_01J00000000000000000000701", "BeforeEvict")
        .await?;
    assert_eq!(ok_write.status_code, 201);

    // 4. soft_evict_pending blocks acc1 writes immediately, but DOES NOT free the seat!
    let soft = fx
        .bus
        .dispatch(
            &admin,
            cmd(
                "lic.seat.evict",
                json!({"leaseId": g1.lease_id.as_str(), "expectedFencingSeq": 1, "confirm": false}),
            ),
        )
        .await?;
    assert_eq!(soft.data["status"], "soft_evict_pending");
    assert_eq!(soft.data["released"], false);
    assert_eq!(soft.data["fencingSeq"], 1);
    assert_eq!(soft.data["clientGraceWindow"], 900);
    // Occupancy MUST still be 2 (active_seats, quota, audit log, and 3rd client 429).
    assert_eq!(fx.active_seats(&admin).await?.len(), 2);
    let quota_soft = fx
        .store
        .check_quota_for_org(&acc3, "max_concurrent_seats", 1)
        .await?;
    assert_eq!(
        (quota_soft.used, quota_soft.limit, quota_soft.allowed),
        (2, 2, false)
    );
    let still_full = fx
        .acquire(&acc3, "slot-3")
        .await
        .err()
        .ok_or("expected 429 while soft_evict_pending")?;
    assert_eq!(
        (still_full.status, still_full.code.as_str()),
        (429, "SEAT_POOL_EXHAUSTED")
    );
    // Old holder cannot write while soft_evict_pending.
    let blocked_soft = fx
        .write_direction(
            &acc1,
            &g1,
            "dir_01J00000000000000000000702",
            "DuringSoftEvict",
        )
        .await
        .err()
        .ok_or("expected 403 while soft_evict_pending")?;
    assert_eq!(
        (blocked_soft.status, blocked_soft.code.as_str()),
        (403, "SEAT_LEASE_INVALID")
    );

    // 5. Transaction abort BEFORE commit (rollback): nothing changes in DB or audit log.
    {
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(&admin, 1, false)?;
        let mut tx = TenantTx::begin(&fx.runtime_pool, TenantTxPrologue::write(prologue)).await?;
        let pending_commit = evict_seat_in_tx(&mut tx, &admin, &g1.lease_id, Some(1), true).await?;
        assert_eq!(pending_commit["status"], "evicted");
        assert_eq!(pending_commit["fencingSeq"], 2);
        // Simulate crash/disconnect before commit by rolling back.
        tx.rollback().await?;
    }
    let (st_after_abort, seq_after_abort, released_after_abort): (String, i64, Option<i64>) =
        sqlx::query_as(
            "SELECT status, fencing_seq, extract(epoch from released_at)::bigint
             FROM lic_seat_leases WHERE lease_id = $1",
        )
        .bind(g1.lease_id.as_str())
        .fetch_one(&fx.admin_pool)
        .await?;
    assert_eq!(
        (
            st_after_abort.as_str(),
            seq_after_abort,
            released_after_abort
        ),
        ("soft_evict_pending", 1, None)
    );
    assert_eq!(fx.active_seats(&admin).await?.len(), 2);
    let evicted_audits_before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM lic_seat_audit_log WHERE lease_id = $1 AND event_type = 'evicted'",
    )
    .bind(g1.lease_id.as_str())
    .fetch_one(&fx.admin_pool)
    .await?;
    assert_eq!(evicted_audits_before, 0);

    // 6. Confirm eviction (commit succeeds; simulate lost response + duplicate retry).
    let confirmed = fx
        .bus
        .dispatch(
            &admin,
            cmd(
                "lic.seat.evict",
                json!({"leaseId": g1.lease_id.as_str(), "expectedFencingSeq": 1, "confirm": true}),
            ),
        )
        .await?;
    assert_eq!(confirmed.data["status"], "evicted");
    assert_eq!(confirmed.data["released"], true);
    assert_eq!(confirmed.data["fencingSeq"], 2);
    assert_eq!(fx.active_seats(&admin).await?.len(), 1);
    // Duplicate confirm retry after commit (response lost) MUST NOT free a second seat!
    for seq_opt in [json!(1), json!(2), Value::Null] {
        let dup = fx
            .bus
            .dispatch(
                &admin,
                cmd(
                    "lic.seat.evict",
                    json!({"leaseId": g1.lease_id.as_str(), "expectedFencingSeq": seq_opt, "confirm": true}),
                ),
            )
            .await
            .err()
            .ok_or("expected 403 on duplicate evict")?;
        assert_eq!((dup.status, dup.code.as_str()), (403, "SEAT_LEASE_INVALID"));
    }
    assert_eq!(fx.active_seats(&admin).await?.len(), 1);
    let evicted_audits_after: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM lic_seat_audit_log WHERE lease_id = $1 AND event_type = 'evicted'",
    )
    .bind(g1.lease_id.as_str())
    .fetch_one(&fx.admin_pool)
    .await?;
    assert_eq!(evicted_audits_after, 1);
    // Old grant cannot write, heartbeat, or release — and never revives!
    let blocked_after = fx
        .write_direction(&acc1, &g1, "dir_01J00000000000000000000703", "AfterConfirm")
        .await
        .err()
        .ok_or("expected 403 after confirmed evict")?;
    assert_eq!(
        (blocked_after.status, blocked_after.code.as_str()),
        (403, "SEAT_LEASE_INVALID")
    );
    let hb_err = with_seat_grant(
        Some(g1.clone()),
        fx.bus.dispatch(&acc1, cmd("lic.seat.heartbeat", json!({}))),
    )
    .await
    .err()
    .ok_or("expected 403 on heartbeat after evict")?;
    assert_eq!(
        (hb_err.status, hb_err.code.as_str()),
        (403, "SEAT_LEASE_INVALID")
    );
    let (st_final, seq_final): (String, i64) =
        sqlx::query_as("SELECT status, fencing_seq FROM lic_seat_leases WHERE lease_id = $1")
            .bind(g1.lease_id.as_str())
            .fetch_one(&fx.admin_pool)
            .await?;
    assert_eq!((st_final.as_str(), seq_final), ("evicted", 2));

    // 7. 3rd client now acquires the freed slot and performs one successful write.
    let g3 = fx.acquire(&acc3, "slot-3").await?;
    assert_eq!(g3.fencing_seq, 1);
    assert_eq!(fx.active_seats(&admin).await?.len(), 2);
    let acc3_write = fx
        .write_direction(
            &acc3,
            &g3,
            "dir_01J00000000000000000000704",
            "NewHolderWrite",
        )
        .await?;
    assert_eq!(acc3_write.status_code, 201);

    // 8. Concurrent evict (confirm: true) vs write with old generation (g3, fencing_seq = 1):
    //    (a) Deterministic lock serialization: evict holds FOR UPDATE OF p,l while write waits
    //        on FOR SHARE OF p,l; once evict commits, the waiting write MUST fail with 403.
    let evict_prologue = TenantPrologueCtx::from_verified_tenant_ctx(&admin, 1, false)?;
    let mut evict_tx =
        TenantTx::begin(&fx.runtime_pool, TenantTxPrologue::write(evict_prologue)).await?;
    let locked_evict = evict_seat_in_tx(&mut evict_tx, &admin, &g3.lease_id, Some(1), true).await?;
    assert_eq!(locked_evict["status"], "evicted");
    assert_eq!(locked_evict["fencingSeq"], 2);

    let bus_for_race = Arc::clone(&fx.bus);
    let acc3_for_race = acc3.clone();
    let g3_for_race = g3.clone();
    let waiting_write = tokio::spawn(async move {
        with_seat_grant(
            Some(g3_for_race),
            bus_for_race.dispatch(
                &acc3_for_race,
                cmd(
                    "org.direction.create",
                    json!({"id": "dir_01J00000000000000000000705", "name": "RacedWrite"}),
                ),
            ),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    evict_tx.commit().await?;
    let raced_res = waiting_write.await?;
    let raced_err = raced_res
        .err()
        .ok_or("waiting write must fail after evict commits")?;
    assert_eq!(
        (raced_err.status, raced_err.code.as_str()),
        (403, "SEAT_LEASE_INVALID")
    );

    //    (b) Unordered concurrent tokio::join! race on g2 (evict vs write):
    let (evict_res, write_res) =
        tokio::join!(
        fx.bus.dispatch(
            &admin,
            cmd(
                "lic.seat.evict",
                json!({"leaseId": g2.lease_id.as_str(), "expectedFencingSeq": 1, "confirm": true}),
            ),
        ),
        fx.write_direction(&acc2, &g2, "dir_01J00000000000000000000706", "JoinRaceWrite"),
    );
    let evict_ok = evict_res?;
    assert_eq!(
        (
            evict_ok.data["status"].as_str(),
            evict_ok.data["fencingSeq"].as_i64()
        ),
        (Some("evicted"), Some(2))
    );
    // Depending on lock acquisition order, write_res either succeeded BEFORE evict or failed with 403 AFTER evict.
    if let Err(err) = write_res {
        assert_eq!((err.status, err.code.as_str()), (403, "SEAT_LEASE_INVALID"));
    }
    // After evict committed, any subsequent write with g2 MUST fail with 403.
    let post_race_err = fx
        .write_direction(
            &acc2,
            &g2,
            "dir_01J00000000000000000000707",
            "PostRaceWrite",
        )
        .await
        .err()
        .ok_or("expected 403 after race evict")?;
    assert_eq!(
        (post_race_err.status, post_race_err.code.as_str()),
        (403, "SEAT_LEASE_INVALID")
    );

    // 9. Recovery / audit order verification: active seats = 0 and audit sequence is strictly ordered.
    assert_eq!(fx.active_seats(&admin).await?.len(), 0);
    let g1_events: Vec<(String, i32)> = sqlx::query_as(
        "SELECT event_type, active_seats_after
         FROM lic_seat_audit_log
         WHERE lease_id = $1
         ORDER BY created_at, audit_id",
    )
    .bind(g1.lease_id.as_str())
    .fetch_all(&fx.admin_pool)
    .await?;
    assert_eq!(
        g1_events,
        vec![
            ("acquire".to_owned(), 1),
            ("soft_evict_pending".to_owned(), 2),
            ("evicted".to_owned(), 1),
        ]
    );

    fx.close().await;
    Ok(())
}

/// E4.2/last-seat: capacity 50, active 49 -> two concurrent acquires (1 winner) ->
/// duplicate release of winner (active stays 49) -> new acquire (active becomes 50).
#[tokio::test]
async fn seat_lease_e4_2_last_seat_race_and_duplicate_release() -> TestResult {
    let fx = SeatPgFixture::start("seat_e4_2_last_seat_db", 50).await?;
    let actor = fx.ctx_for(ActorId::generate(), "chief_accountant", ActorKind::Human);

    for i in 0..49 {
        let g = fx.acquire(&actor, &format!("seat-{i:02}")).await?;
        assert_eq!(g.fencing_seq, 1);
    }
    assert_eq!(fx.active_seats(&actor).await?.len(), 49);

    let (r1, r2) = tokio::join!(
        fx.acquire(&actor, "contender-a"),
        fx.acquire(&actor, "contender-b"),
    );
    let mut winners = Vec::new();
    let mut exhausted = 0usize;
    for res in [r1, r2] {
        match res {
            Ok(g) => winners.push(g),
            Err(err) => {
                assert_eq!(
                    (err.status, err.code.as_str()),
                    (429, "SEAT_POOL_EXHAUSTED")
                );
                exhausted += 1;
            }
        }
    }
    assert_eq!(winners.len(), 1, "initial_winners must be 1");
    assert_eq!(exhausted, 1, "exactly one contender must get 429");
    assert_eq!(fx.active_seats(&actor).await?.len(), 50);

    let winner = winners.remove(0);
    // First release succeeds -> 49 active.
    let rel1 = with_seat_grant(
        Some(winner.clone()),
        fx.bus.dispatch(&actor, cmd("lic.seat.release", json!({}))),
    )
    .await?;
    assert_eq!(rel1.data["released"], true);
    assert_eq!(fx.active_seats(&actor).await?.len(), 49);

    // Duplicate release fails cleanly -> still 49 active.
    let rel2 = with_seat_grant(
        Some(winner.clone()),
        fx.bus.dispatch(&actor, cmd("lic.seat.release", json!({}))),
    )
    .await
    .err()
    .ok_or("duplicate release must fail")?;
    assert_eq!(
        (rel2.status, rel2.code.as_str()),
        (403, "SEAT_LEASE_INVALID")
    );
    assert_eq!(fx.active_seats(&actor).await?.len(), 49);

    // New acquire succeeds -> 50 active.
    let replacement = fx.acquire(&actor, "replacement-50").await?;
    assert_eq!(replacement.fencing_seq, 1);
    assert_eq!(fx.active_seats(&actor).await?.len(), 50);

    // Pool is now full again -> next acquire gets 429.
    let over_cap = fx
        .acquire(&actor, "over-cap-51")
        .await
        .err()
        .ok_or("expected 429 at 50/50")?;
    assert_eq!(
        (over_cap.status, over_cap.code.as_str()),
        (429, "SEAT_POOL_EXHAUSTED")
    );

    // Verify no lease_id leakage of bearer material in active list.
    let active = fx.active_seats(&actor).await?;
    assert_eq!(active.len(), 50);
    assert!(active.iter().all(|row| {
        row["leaseId"]
            .as_str()
            .is_some_and(|id| PrefixedUlid::parse_with_prefix("lse", id).is_ok())
            && row.get("leaseToken").is_none()
    }));

    fx.close().await;
    Ok(())
}
