//! Real PostgreSQL 19.0 protocol regression test for stale placement endpoint `7 -> 8`
//! after a lost cutover response (`Z304`, `C63c`):
//! - Verifies `PlacementGuardCommandBus` rejects stale `expected_placement_epoch = 7` once
//!   `aifina_cp.org_placement` has moved to `8` (`409 aifina.sys.placement_fenced`, `0` inner
//!   writes invoked, L1 route cache invalidated).
//! - Verifies `MIGRATING_FENCED` blocks writes fail-closed (`409 aifina.sys.placement_fenced`).
//! - Verifies `PlacementGuardCommandBus::dispatch` enforces
//!   `PlacementRouter::is_route_boot_verified` and rejects an unverified destination route
//!   `(O, pod_8, 9)` before external-anchor confirmation (`0` writes on unverified `8`).
//! - Verifies admitted writes on `8` execute exactly once (zero writes on `7`).
//! - Explicitly notes `DEV-C63C-01`: `packages/erp-sdk/crates/axioma-store-pg/src/placement_router.rs`
//!   (lines 205-267) lacks `boot_verified_predicate` on post-fence reload compared to
//!   `aifina-store-pg/src/placement_router/fenced_write.rs` (lines 107-115).
//!
//! Explicit neighbor stubs:
//! - `CountingCommandBus` replaces the inner domain command handler solely to prove `0` writes
//!   reach the writer under stale epoch `7` or `MIGRATING_FENCED` and `1` write reaches it on `8`.
//! - Real `aifina_cp` schema, `cp_cas_org_placement`, `TenantPodRepo::cas_placement_epoch`,
//!   `PlacementRouter`, and `PlacementGuardCommandBus` run against live PostgreSQL 19.0.
//!
//! Run with `AIFINA_C63_PG_URL=postgres://...`.

#![forbid(unsafe_code)]

use aifina_api::{PlacementGuardCommandBus, with_expected_placement_epoch};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use aifina_store_pg::{
    PgStoreError, PlacementRouter, TenantPodRepo, apply_control_plane_migrations,
    cp_cas_org_placement,
};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ORG_A: &str = "org_01J00000000000000000000001";
const TENANT_1: &str = "ten_01J00000000000000000000001";

struct CountingCommandBus {
    writes: Arc<AtomicUsize>,
}

impl CommandBus for CountingCommandBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        let writes = Arc::clone(&self.writes);
        Box::pin(async move {
            writes.fetch_add(1, Ordering::SeqCst);
            Ok(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 201,
                idempotency_replayed: false,
                data: json!({"command": cmd.command_key, "accepted": true}),
            })
        })
    }
}

fn test_ctx() -> TestResult<TenantCtx> {
    Ok(TenantCtx {
        tenant_id: TenantId::parse(TENANT_1)?,
        org_id: OrgId::parse(ORG_A)?,
        actor_id: ActorId::parse("usr_01J00000000000000000000001")?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse("ses_01J00000000000000000000001")?,
        active_role_id: "sales_manager".to_owned(),
        policy_epoch: 3,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "dir_01J00000000000000000000001".to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}

fn sample_cmd(key: &str) -> CommandEnvelope {
    CommandEnvelope {
        command_key: "sibling.deal.create_invoice".to_owned(),
        idempotency_key: key.to_owned(),
        payload: json!({"dealId": "01940000-0000-7000-8000-000000000012"}),
    }
}

#[tokio::test]
async fn placement_cutover_rejects_stale_route_7_and_allows_verified_route_8() -> TestResult {
    let Ok(url) = std::env::var("AIFINA_C63_PG_URL") else {
        eprintln!("skipping PG19 test: AIFINA_C63_PG_URL not set");
        return Ok(());
    };
    let cp = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await?;
    sqlx::raw_sql(
        "DO $$
         DECLARE r text;
         BEGIN
           FOREACH r IN ARRAY ARRAY['aifina_cp_owner','aifina_cp_runtime','cp_entitlement_applier','aifina_runtime','aifina_migrator'] LOOP
             IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = r) THEN
               EXECUTE format('CREATE ROLE %I NOLOGIN', r);
             END IF;
           END LOOP;
         END $$;",
    )
    .execute(&cp)
    .await?;
    apply_control_plane_migrations(&cp).await?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_account (id, owner_identity_id, display_name, tier_plan)
         VALUES ($1, 'usr_01J00000000000000000000001', 'C63c Org', 'PRO')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(TENANT_1)
    .execute(&cp)
    .await?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_pod_catalog (pod_id, tier_kind, odyssey_rw_endpoint, odyssey_ro_endpoint, direct_pg_migrator_dsn_ref, capacity_max_orgs, status)
         VALUES ('pod_7', 'DEDICATED_DB', $1, $1, 'pg://7', 10, 'ONLINE_ACCEPTING'),
                ('pod_8', 'DEDICATED_DB', $1, $1, 'pg://8', 10, 'ONLINE_ACCEPTING')
         ON CONFLICT (pod_id) DO NOTHING",
    )
    .bind(&url)
    .execute(&cp)
    .await?;

    // Start cleanly at placement_epoch 1 (insert both cp_tenant_placement and org_placement).
    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank, placement_epoch, freeze_state)
         VALUES ($1, $2, 'pod_7', 'pod_7', 1, 1, 1, 'ACTIVE')
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(ORG_A)
    .bind(TENANT_1)
    .execute(&cp)
    .await?;
    let mut epoch = cp_cas_org_placement(&cp, (ORG_A, TENANT_1, "pod_7"), 0, "ACTIVE").await?;
    assert_eq!(epoch, 1);
    while epoch < 7 {
        epoch = TenantPodRepo::cas_placement_epoch(&cp, ORG_A, epoch, "pod_7", "pod_7", "ACTIVE")
            .await?;
    }
    assert_eq!(epoch, 7);

    let router = Arc::new(PlacementRouter::with_control_plane(cp.clone()));
    router.register_pod_pools("pod_7", cp.clone(), cp.clone());
    router.register_pod_pools("pod_8", cp.clone(), cp.clone());

    let writes = Arc::new(AtomicUsize::new(0));
    let guarded = PlacementGuardCommandBus::new(
        Arc::new(CountingCommandBus {
            writes: Arc::clone(&writes),
        }),
        Some(Arc::clone(&router)),
        Some(cp.clone()),
    );
    let ctx = test_ctx()?;

    // Warm L1 cache with epoch 7 (`pod_7`).
    let r7 = router.resolve(ORG_A).await?;
    assert_eq!((r7.placement_epoch, r7.pod_id.as_str()), (7, "pod_7"));

    // Cutover 7 -> 8 (`MIGRATING_FENCED` first, then `ACTIVE` on `pod_8`), simulating lost answer.
    let e_fenced =
        TenantPodRepo::cas_placement_epoch(&cp, ORG_A, 7, "pod_7", "db7", "MIGRATING_FENCED")
            .await?;
    assert_eq!(e_fenced, 8);
    let err_migrating = with_expected_placement_epoch(
        7,
        guarded.dispatch(&ctx, sample_cmd("stale-task-migrating-7")),
    )
    .await
    .unwrap_err();
    assert_eq!(err_migrating.status, 409);
    assert_eq!(err_migrating.code, "aifina.sys.placement_fenced");
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert!(matches!(
        router.resolve(ORG_A).await,
        Err(PgStoreError::PlacementFenced(_))
    ));

    // Complete move to `pod_8` (`ACTIVE`), epoch = 9 (strict monotonic CAS after MIGRATING_FENCED).
    let live_epoch =
        TenantPodRepo::cas_placement_epoch(&cp, ORG_A, 8, "pod_8", "db8", "ACTIVE").await?;
    assert_eq!(live_epoch, 9);

    // Late task carrying old address/epoch 7 MUST be rejected (0 writes).
    let err_stale_7 =
        with_expected_placement_epoch(7, guarded.dispatch(&ctx, sample_cmd("stale-task-epoch-7")))
            .await
            .unwrap_err();
    assert_eq!(err_stale_7.status, 409);
    assert_eq!(err_stale_7.code, "aifina.sys.placement_fenced");
    assert_eq!(writes.load(Ordering::SeqCst), 0);

    // Boot verification gate blocks unverified route `(O, pod_8, 9)` before anchor confirmation.
    let anchor_verified = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&anchor_verified);
    router.set_boot_verified_predicate(Arc::new(move |org, pod, ep| {
        flag.load(Ordering::SeqCst) && org == ORG_A && pod == "pod_8" && ep == live_epoch
    }));
    let resolved = router.resolve(ORG_A).await?;
    assert_eq!(
        (resolved.pod_id.as_str(), resolved.placement_epoch),
        ("pod_8", live_epoch)
    );
    assert!(!anchor_verified.load(Ordering::SeqCst));

    // Attempt a write with live_epoch while anchor_verified=false -> MUST fail closed (0 writes).
    let err_unverified = with_expected_placement_epoch(
        live_epoch,
        guarded.dispatch(&ctx, sample_cmd("unverified-task-epoch-9")),
    )
    .await
    .unwrap_err();
    assert_eq!(err_unverified.status, 409);
    assert_eq!(err_unverified.code, "aifina.sys.placement_fenced");
    assert!(
        err_unverified.detail.contains("PLACEMENT_UNVERIFIED_ROUTE"),
        "unexpected detail: {}",
        err_unverified.detail
    );
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert!(router.cached_placement_epoch(ORG_A).is_none());

    // Attempt a write without explicit expected epoch while anchor_verified=false -> still blocked.
    let err_unverified_no_hint = guarded
        .dispatch(&ctx, sample_cmd("unverified-task-no-hint"))
        .await
        .unwrap_err();
    assert_eq!(err_unverified_no_hint.status, 409);
    assert_eq!(err_unverified_no_hint.code, "aifina.sys.placement_fenced");
    assert!(
        err_unverified_no_hint
            .detail
            .contains("PLACEMENT_UNVERIFIED_ROUTE"),
        "unexpected detail: {}",
        err_unverified_no_hint.detail
    );
    assert_eq!(writes.load(Ordering::SeqCst), 0);

    // Once external-anchor confirmation flips true and caller uses live_epoch, write executes once.
    anchor_verified.store(true, Ordering::SeqCst);
    let receipt = with_expected_placement_epoch(
        live_epoch,
        guarded.dispatch(&ctx, sample_cmd("verified-task-epoch-9")),
    )
    .await?;
    assert_eq!(receipt.status_code, 201);
    assert_eq!(writes.load(Ordering::SeqCst), 1);

    Ok(())
}
