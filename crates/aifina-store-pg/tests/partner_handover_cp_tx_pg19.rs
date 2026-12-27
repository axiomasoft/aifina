//! Live PostgreSQL 19 integration tests for atomic Control Plane client handover (I39 / Z98):
//! - Pre-commit transaction rollback leaves grant, pool, handover, and outbox untouched.
//! - Concurrent `tokio::join!` handover confirmation (`h4`) produces exactly one 4 -> 5 transition,
//!   pool deactivation, `MCHD_REVOKE_PENDING`, and 3 outbox tasks while preserving neighbor org B.
//! - Idempotent replay under `h4` returns the exact committed record; tampered body/target is
//!   rejected (409); fresh key without an active grant is rejected (409) instead of returning C's
//!   historical handover.
//! - Connecting firm H and replaying old intent (with new key or tampered `h4`) rejects without
//!   revoking H; replaying exact historical `h4` returns C's history without revoking H.
//! - Data Plane `FORCE RLS` isolates org O and org B across `agt_autonomy_grants`,
//!   `partner_confirmation_tokens`, and `partner_handover_step_log`.
//! - Real PostgreSQL 19 container restart (`docker restart`) preserves committed handover state
//!   and post-restart idempotency/fencing invariants.

use std::net::{SocketAddr, TcpStream};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aifina_core::PrefixedUlid;
use aifina_partners::PartnerError;
use aifina_partners::client_handover::{HandoverRequest, PartnerHandoverRepository as _};
use aifina_store_pg::control_plane::apply_control_plane_migrations;
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, DATA_PLANE_P27_PARTNER_TX2_DDL_SQL, HandoverIntentBinding,
    PgPartnerHandoverRepository, PlacementRouter, TenantPrologueCtx, begin_read_tx,
    with_handover_binding,
};
use aifina_testkit::TestPg19;
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};

const CLUSTER_INIT_SQL: &str =
    include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");
const PG19_BOOTSTRAP_SQL: &str = include_str!(
    "../../../plan/examples/migrations/0001_pg19_roles_gucs_and_paired_rls_helpers.sql"
);
const ROLE_PASSWORDS_SQL: &str = "
    ALTER ROLE aifina_migrator   WITH PASSWORD 'aifina_mig_pw';
    ALTER ROLE aifina_runtime    WITH PASSWORD 'aifina_rt_pw';
    ALTER ROLE aifina_worker     WITH PASSWORD 'aifina_wrk_pw';
    ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_pw';
    ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rep_pw';";

const TENANT_O: &str = "ten_01J00000000000000000000010";
const TENANT_B: &str = "ten_01J00000000000000000000020";
const ACC_O: &str = "acc_01J00000000000000000000010";
const ACC_B: &str = "acc_01J00000000000000000000020";
const ORG_O: &str = "org_01J00000000000000000000010";
const ORG_B: &str = "org_01J00000000000000000000020";
const OWNER_O: &str = "usr_01J00000000000000000000010";
const OWNER_B: &str = "usr_01J00000000000000000000020";
const FIRM_C: &str = "prt_01J00000000000000000000030";
const FIRM_H: &str = "prt_01J00000000000000000000040";
const FIRM_C_OWNER: &str = "usr_01J00000000000000000000031";
const FIRM_H_OWNER: &str = "usr_01J00000000000000000000041";
const STAFF_C: &str = "pst_01J00000000000000000000032";
const STAFF_H: &str = "pst_01J00000000000000000000042";
const STAFF_C_IDENT: &str = "usr_01J00000000000000000000033";
const STAFF_H_IDENT: &str = "usr_01J00000000000000000000043";
const GRANT_O_C: &str = "grt_01J00000000000000000000050";
const GRANT_B_C: &str = "grt_01J00000000000000000000051";
const GRANT_O_H: &str = "grt_01J00000000000000000000052";
const POOL_O_C: &str = "pas_01J00000000000000000000060";
const POOL_B_C: &str = "pas_01J00000000000000000000061";
const POOL_O_H: &str = "pas_01J00000000000000000000062";
const AGT_O: &str = "agp_01J00000000000000000000070";
const AGT_B: &str = "agp_01J00000000000000000000071";
const TOK_O: &str = "pct_01J00000000000000000000080";
const TOK_B: &str = "pct_01J00000000000000000000081";

async fn bootstrap_schema_and_fixtures(admin_pool: &PgPool) -> Result<(), String> {
    sqlx::raw_sql(CLUSTER_INIT_SQL)
        .execute(admin_pool)
        .await
        .map_err(|e| format!("cluster init failed: {e}"))?;
    sqlx::raw_sql(ROLE_PASSWORDS_SQL)
        .execute(admin_pool)
        .await
        .map_err(|e| format!("role passwords failed: {e}"))?;
    sqlx::raw_sql(PG19_BOOTSTRAP_SQL)
        .execute(admin_pool)
        .await
        .map_err(|e| format!("pg19 bootstrap failed: {e}"))?;
    apply_control_plane_migrations(admin_pool)
        .await
        .map_err(|e| format!("cp migrations failed: {e}"))?;
    sqlx::raw_sql(DATA_PLANE_IDEMPOTENCY_DDL_SQL)
        .execute(admin_pool)
        .await
        .map_err(|e| format!("data plane idempotency ddl failed: {e}"))?;
    sqlx::raw_sql(DATA_PLANE_P27_PARTNER_TX2_DDL_SQL)
        .execute(admin_pool)
        .await
        .map_err(|e| format!("partner tx2 ddl failed: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_pod_catalog
             (pod_id, tier_kind, odyssey_rw_endpoint, odyssey_ro_endpoint,
              direct_pg_migrator_dsn_ref, capacity_max_orgs, active_orgs_count, status)
         VALUES ('pod_01', 'SHARED_POD', 'postgres://pod_01/rw', 'postgres://pod_01/ro',
                 'postgres://pod_01/mig', 500, 2, 'ONLINE_ACCEPTING')
         ON CONFLICT (pod_id) DO NOTHING",
    )
    .execute(admin_pool)
    .await
    .map_err(|e| e.to_string())?;

    for (acc, owner, org, name) in [
        (ACC_O, OWNER_O, ORG_O, "Client Org O"),
        (ACC_B, OWNER_B, ORG_B, "Neighbor Org B"),
    ] {
        sqlx::query(
            "INSERT INTO aifina_cp.cp_tenant_account (id, owner_identity_id, display_name, tier_plan)
             VALUES ($1, $2, $3, 'PRO')
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(acc)
        .bind(owner)
        .bind(name)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO aifina_cp.cp_tenant_placement
                 (org_id, tenant_account_id, pod_id, db_name, placement_epoch, freeze_state)
             VALUES ($1, $2, 'pod_01', 'aifina_pod_01', 7, 'ACTIVE')
             ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(org)
        .bind(acc)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO aifina_cp.cp_org_eio_verification (org_id, identity_id, egrul_verified)
             VALUES ($1, $2, TRUE)
             ON CONFLICT (org_id, identity_id) DO NOTHING",
        )
        .bind(org)
        .bind(owner)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    for (firm, owner, slug, name, staff_id, staff_ident, bucket) in [
        (
            FIRM_C,
            FIRM_C_OWNER,
            "firm-c",
            "Outsourcer C",
            STAFF_C,
            STAFF_C_IDENT,
            10_i32,
        ),
        (
            FIRM_H,
            FIRM_H_OWNER,
            "firm-h",
            "Candidate H",
            STAFF_H,
            STAFF_H_IDENT,
            20_i32,
        ),
    ] {
        sqlx::query(
            "INSERT INTO aifina_cp.cp_partner_firm
                 (id, owner_identity_id, slug, brand_name, affinity_bucket, status)
             VALUES ($1, $2, $3, $4, $5, 'ACTIVE')
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(firm)
        .bind(owner)
        .bind(slug)
        .bind(name)
        .bind(bucket)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO aifina_cp.cp_partner_staff
                 (id, partner_firm_id, identity_id, conveyor_role, status)
             VALUES ($1, $2, $3, 'LEAD_ACCOUNTANT', 'ACTIVE')
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(staff_id)
        .bind(firm)
        .bind(staff_ident)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    // Seed Org O -> Firm C at engagement_epoch = 4 (Z98) and neighbor Org B -> Firm C at epoch = 4.
    for (grant_id, acc, org, pool_id) in [
        (GRANT_O_C, ACC_O, ORG_O, POOL_O_C),
        (GRANT_B_C, ACC_B, ORG_B, POOL_B_C),
    ] {
        sqlx::query(
            "INSERT INTO aifina_cp.cp_partner_client_grant
                 (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode,
                  engagement_epoch, status)
             VALUES ($1, $2, $3, $4, 'COLLABORATIVE', 'direct', 4, 'ACTIVE')",
        )
        .bind(grant_id)
        .bind(FIRM_C)
        .bind(acc)
        .bind(org)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO aifina_cp.cp_partner_pool_assignment
                 (id, partner_firm_id, staff_id, pool_code, client_org_id, conveyor_role,
                  assignment_epoch, engagement_epoch, is_active)
             VALUES ($1, $2, $3, 'default', $4, 'LEAD_ACCOUNTANT', 1, 4, TRUE)",
        )
        .bind(pool_id)
        .bind(FIRM_C)
        .bind(STAFF_C)
        .bind(org)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    // Seed Data Plane `core_organization` rows for begin_write_tx / begin_read_tx prologue.
    sqlx::query(
        "INSERT INTO public.ref_currency
             (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at)
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1796600000)
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(admin_pool)
    .await
    .map_err(|e| e.to_string())?;

    for (org_id, acc_id, name) in [
        (ORG_O, ACC_O, "Client Org O"),
        (ORG_B, ACC_B, "Neighbor Org B"),
    ] {
        sqlx::query(
            "INSERT INTO public.core_organization
                 (id, created_at, name, country_jurisdiction_id, functional_currency,
                  tenant_account_id, placement_epoch, write_fence_state)
             VALUES ($1, 1796600000, $2, 'RU', 'RUB', $3, 7, 'ACTIVE')
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(org_id)
        .bind(name)
        .bind(acc_id)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    // Seed Data Plane TX2 fixtures for BOTH Org O and Org B under superuser.
    for (agt_id, tok_id, tenant_id, org_id, grant_id) in [
        (AGT_O, TOK_O, TENANT_O, ORG_O, GRANT_O_C),
        (AGT_B, TOK_B, TENANT_B, ORG_B, GRANT_B_C),
    ] {
        sqlx::query(
            "INSERT INTO public.agt_autonomy_grants
                 (id, tenant_id, org_id, issuer_identity_id, issuer_engagement_id,
                  engagement_epoch, status)
             VALUES ($1, $2, $3, $4, $5, 4, 'ACTIVE')",
        )
        .bind(agt_id)
        .bind(tenant_id)
        .bind(org_id)
        .bind(STAFF_C_IDENT)
        .bind(grant_id)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO public.partner_confirmation_tokens
                 (token_id, tenant_id, org_id, engagement_epoch, status)
             VALUES ($1, $2, $3, 4, 'PREPARED')",
        )
        .bind(tok_id)
        .bind(tenant_id)
        .bind(org_id)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    Ok(())
}

async fn connect_pool(dsn: &str) -> Result<PgPool, String> {
    PgPoolOptions::new()
        .max_connections(8)
        .connect(dsn)
        .await
        .map_err(|e| format!("connect failed: {e}"))
}

fn build_repo(cp_pool: PgPool, runtime_pool: PgPool) -> PgPartnerHandoverRepository {
    let router = Arc::new(PlacementRouter::with_control_plane(cp_pool.clone()));
    router.register_pod_pools("pod_01", runtime_pool.clone(), runtime_pool);
    PgPartnerHandoverRepository::new(cp_pool, router)
}

fn req_o(key: &str) -> HandoverRequest {
    HandoverRequest {
        org_id: ORG_O.to_owned(),
        actor_id: OWNER_O.to_owned(),
        is_verified_eio: true,
        is_owner_or_ceo: true,
        idempotency_key: key.to_owned(),
        now_secs: 1_796_600_000,
    }
}

fn binding_c_v4() -> HandoverIntentBinding {
    HandoverIntentBinding {
        expected_partner_firm_id: Some(FIRM_C.to_owned()),
        expected_grant_id: Some(GRANT_O_C.to_owned()),
        expected_engagement_epoch: Some(4),
        intent: Some("TERMINATE_PARTNER_HANDOVER".to_owned()),
    }
}

async fn connect_firm_h(admin_pool: &PgPool) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_client_grant
             (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode,
              engagement_epoch, status)
         VALUES ($1, $2, $3, $4, 'COLLABORATIVE', 'direct', 5, 'ACTIVE')",
    )
    .bind(GRANT_O_H)
    .bind(FIRM_H)
    .bind(ACC_O)
    .bind(ORG_O)
    .execute(admin_pool)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_pool_assignment
             (id, partner_firm_id, staff_id, pool_code, client_org_id, conveyor_role,
              assignment_epoch, engagement_epoch, is_active)
         VALUES ($1, $2, $3, 'default', $4, 'LEAD_ACCOUNTANT', 1, 5, TRUE)",
    )
    .bind(POOL_O_H)
    .bind(FIRM_H)
    .bind(STAFF_H)
    .bind(ORG_O)
    .execute(admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[tokio::test]
async fn z98_atomic_cp_handover_race_idempotency_rollback_and_force_rls() -> Result<(), String> {
    let pg = TestPg19::start("handover-cp-z98", "aifina_i39", "aifina_super_pw")?;
    let admin_pool = connect_pool(&pg.dsn("aifina_i39", "postgres", "aifina_super_pw")).await?;
    bootstrap_schema_and_fixtures(&admin_pool).await?;

    let cp_pool = connect_pool(&pg.dsn("aifina_i39", "aifina_cp_runtime", "aifina_cp_pw")).await?;
    let runtime_pool =
        connect_pool(&pg.dsn("aifina_i39", "aifina_runtime", "aifina_rt_pw")).await?;
    let repo = build_repo(cp_pool.clone(), runtime_pool.clone());

    // 1. Rollback verification ("До фиксации отменить транзакцию"):
    // Execute cp_initiate_client_handover inside an explicit transaction and ROLLBACK.
    {
        let mut tx = cp_pool.begin().await.map_err(|e| e.to_string())?;
        let row = sqlx::query(
            "SELECT out_old_engagement_epoch, out_new_engagement_epoch, out_is_replay
             FROM aifina_cp.cp_initiate_client_handover($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind("hnd_01J00000000000000000000099")
        .bind(ORG_O)
        .bind(OWNER_O)
        .bind("tsk_01J00000000000000000000099")
        .bind("h4_rolled_back")
        .bind(FIRM_C)
        .bind(GRANT_O_C)
        .bind(4_i64)
        .bind("TERMINATE_PARTNER_HANDOVER")
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| format!("rollback probe call failed: {e}"))?;
        assert_eq!(row.get::<i64, _>("out_old_engagement_epoch"), 4);
        assert_eq!(row.get::<i64, _>("out_new_engagement_epoch"), 5);
        assert!(!row.get::<bool, _>("out_is_replay"));
        tx.rollback().await.map_err(|e| e.to_string())?;
    }
    let active_after_rb = repo
        .active_engagement_binding(ORG_O)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("grant must remain ACTIVE after rollback")?;
    assert_eq!(active_after_rb.partner_firm_id, FIRM_C);
    assert_eq!(active_after_rb.grant_id, GRANT_O_C);
    assert_eq!(active_after_rb.engagement_epoch, 4);
    let rb_handover_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM aifina_cp.cp_partner_handover")
            .fetch_one(&admin_pool)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(rb_handover_count, 0);

    // 2. Unauthorized actor (Owner B targeting Org O) -> rejected 403 before mutation.
    let foreign_err = repo
        .initiate_cp_handover_bound(
            &HandoverRequest {
                actor_id: OWNER_B.to_owned(),
                ..req_o("h4_foreign_actor")
            },
            &binding_c_v4(),
        )
        .await
        .expect_err("owner B must not initiate handover for org O");
    assert!(matches!(foreign_err, PartnerError::HandoverRejected(_)));
    assert_eq!(foreign_err.to_problem_details().status, 403);

    // 3. Z98 concurrent confirmation from two tabs (`tokio::join!`) with same key `h4`.
    let r1 = req_o("h4");
    let r2 = req_o("h4");
    let b1 = binding_c_v4();
    let b2 = binding_c_v4();
    let (res1, res2) = tokio::join!(
        repo.initiate_cp_handover_bound(&r1, &b1),
        repo.initiate_cp_handover_bound(&r2, &b2)
    );
    let out1 = res1.map_err(|e| format!("tab 1 failed: {e}"))?;
    let out2 = res2.map_err(|e| format!("tab 2 failed: {e}"))?;

    assert_eq!(out1.record, out2.record);
    assert_ne!(
        out1.is_idempotent_replay, out2.is_idempotent_replay,
        "exactly one concurrent tab must commit fresh and the other replay"
    );
    let committed = out1.record.clone();
    assert_eq!(committed.org_id, ORG_O);
    assert_eq!(committed.partner_firm_id, FIRM_C);
    assert_eq!(committed.revoked_grant_id, GRANT_O_C);
    assert_eq!(committed.old_engagement_epoch, 4);
    assert_eq!(committed.new_engagement_epoch, 5);
    assert_eq!(committed.mchd_task_status, "MCHD_REVOKE_PENDING");
    assert_eq!(committed.status, "INITIATED");

    // Verify exact DB counts and neighboring client B preservation.
    let (o_status, o_epoch): (String, i64) = sqlx::query_as(
        "SELECT status, engagement_epoch FROM aifina_cp.cp_partner_client_grant WHERE id = $1",
    )
    .bind(GRANT_O_C)
    .fetch_one(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(o_status, "TERMINATED_BY_CLIENT_HANDOVER");
    assert_eq!(o_epoch, 5);

    let (b_status, b_epoch): (String, i64) = sqlx::query_as(
        "SELECT status, engagement_epoch FROM aifina_cp.cp_partner_client_grant WHERE id = $1",
    )
    .bind(GRANT_B_C)
    .fetch_one(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(b_status, "ACTIVE");
    assert_eq!(b_epoch, 4);

    let o_pool_active: bool = sqlx::query_scalar(
        "SELECT is_active FROM aifina_cp.cp_partner_pool_assignment WHERE id = $1",
    )
    .bind(POOL_O_C)
    .fetch_one(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert!(!o_pool_active);

    let b_pool_active: bool = sqlx::query_scalar(
        "SELECT is_active FROM aifina_cp.cp_partner_pool_assignment WHERE id = $1",
    )
    .bind(POOL_B_C)
    .fetch_one(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert!(b_pool_active);

    let steps = repo
        .read_handover_outbox_steps(&committed.handover_id)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(steps.len(), 3);
    assert_eq!(
        steps
            .iter()
            .map(|s| (
                s.step_name.as_str(),
                s.status.as_str(),
                s.new_engagement_epoch
            ))
            .collect::<Vec<_>>(),
        vec![
            ("DIRECT_AXLIC_ISSUE", "PENDING", 5),
            ("KEK_REWRAP", "PENDING", 5),
            ("POD_REVOKE", "PENDING", 5),
        ]
    );
    let reread = repo
        .read_handover_by_key(ORG_O, "h4")
        .await
        .map_err(|e| e.to_string())?
        .ok_or("committed handover must be readable by key")?;
    assert_eq!(reread, committed);

    // 4. Replay h4 (via trait + task-local binding) -> exact same record, no extra effects.
    let replay_rec = with_handover_binding(binding_c_v4(), repo.initiate_cp_handover(&req_o("h4")))
        .await
        .map_err(|e| format!("h4 replay failed: {e}"))?;
    assert_eq!(replay_rec, committed);

    // 5. Tampered body on h4 (firm / grant / epoch / intent) -> 409 StaleEngagementConflict.
    for tampered in [
        HandoverIntentBinding {
            expected_partner_firm_id: Some(FIRM_H.to_owned()),
            ..binding_c_v4()
        },
        HandoverIntentBinding {
            expected_grant_id: Some(GRANT_O_H.to_owned()),
            ..binding_c_v4()
        },
        HandoverIntentBinding {
            expected_engagement_epoch: Some(5),
            ..binding_c_v4()
        },
        HandoverIntentBinding {
            intent: Some("SWITCH_PAYER_ONLY".to_owned()),
            ..binding_c_v4()
        },
    ] {
        let err = repo
            .initiate_cp_handover_bound(&req_o("h4"), &tampered)
            .await
            .expect_err("tampered body on existing key h4 must be rejected");
        assert!(
            matches!(err, PartnerError::StaleEngagementConflict(_)),
            "expected StaleEngagementConflict, got {err:?}"
        );
        assert_eq!(err.to_problem_details().status, 409);
    }

    // 6. Fresh key for old engagement while no ACTIVE grant exists -> rejected 409 (NOT history!).
    let no_active_err = repo
        .initiate_cp_handover_bound(&req_o("h4_new_key_no_active"), &binding_c_v4())
        .await
        .expect_err("new key without active grant must not return historical handover");
    assert!(matches!(
        no_active_err,
        PartnerError::StaleEngagementConflict(_)
    ));
    assert_eq!(no_active_err.to_problem_details().status, 409);

    // 7. Connect Firm H (ACTIVE at epoch 5) and repeat old intention -> H is NOT revoked!
    connect_firm_h(&admin_pool).await?;

    let stale_new_key = repo
        .initiate_cp_handover_bound(&req_o("h4_old_intent_after_h"), &binding_c_v4())
        .await
        .expect_err("old intent under new key must reject against active firm H");
    assert!(matches!(
        stale_new_key,
        PartnerError::StaleEngagementConflict(_)
    ));

    let hist_replay = repo
        .initiate_cp_handover_bound(&req_o("h4"), &binding_c_v4())
        .await
        .map_err(|e| format!("historical h4 replay failed: {e}"))?;
    assert!(hist_replay.is_idempotent_replay);
    assert_eq!(hist_replay.record.partner_firm_id, FIRM_C);
    assert_eq!(hist_replay.record.revoked_grant_id, GRANT_O_C);

    let tampered_h_on_h4 = repo
        .initiate_cp_handover_bound(
            &req_o("h4"),
            &HandoverIntentBinding {
                expected_partner_firm_id: Some(FIRM_H.to_owned()),
                expected_grant_id: Some(GRANT_O_H.to_owned()),
                expected_engagement_epoch: Some(5),
                intent: Some("TERMINATE_PARTNER_HANDOVER".to_owned()),
            },
        )
        .await
        .expect_err("reusing h4 to target firm H must be rejected");
    assert!(matches!(
        tampered_h_on_h4,
        PartnerError::StaleEngagementConflict(_)
    ));

    let (h_status, h_epoch): (String, i64) = sqlx::query_as(
        "SELECT status, engagement_epoch FROM aifina_cp.cp_partner_client_grant WHERE id = $1",
    )
    .bind(GRANT_O_H)
    .fetch_one(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(h_status, "ACTIVE");
    assert_eq!(h_epoch, 5);
    let h_pool_active: bool = sqlx::query_scalar(
        "SELECT is_active FROM aifina_cp.cp_partner_pool_assignment WHERE id = $1",
    )
    .bind(POOL_O_H)
    .fetch_one(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert!(h_pool_active);

    // 8. Data Plane TX2 cutover + FORCE RLS isolation check under `aifina_runtime` (NOBYPASSRLS).
    repo.execute_pod_cutover(&committed)
        .await
        .map_err(|e| format!("execute_pod_cutover failed: {e}"))?;

    let ctx_b = TenantPrologueCtx {
        tenant_id: TENANT_B.to_owned(),
        org_id: ORG_B.to_owned(),
        actor_id: OWNER_B.to_owned(),
        active_persona: "OWNER".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
        sandbox: false,
        placement_epoch: 7,
    };
    let mut tx_b = begin_read_tx(&runtime_pool, &ctx_b)
        .await
        .map_err(|e| e.to_string())?;
    let b_seen_agt: Vec<(String, String)> =
        sqlx::query_as("SELECT id, status FROM public.agt_autonomy_grants ORDER BY id")
            .fetch_all(tx_b.conn())
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(b_seen_agt, vec![(AGT_B.to_owned(), "ACTIVE".to_owned())]);
    let b_seen_tok: Vec<(String, String)> = sqlx::query_as(
        "SELECT token_id, status FROM public.partner_confirmation_tokens ORDER BY token_id",
    )
    .fetch_all(tx_b.conn())
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(b_seen_tok, vec![(TOK_B.to_owned(), "PREPARED".to_owned())]);
    let b_seen_log: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM public.partner_handover_step_log")
            .fetch_one(tx_b.conn())
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(
        b_seen_log, 0,
        "FORCE RLS must hide org O step log from org B"
    );
    tx_b.commit().await.map_err(|e| e.to_string())?;

    // Under Org O's 8-GUC context, Org O sees ONLY its own revoked grant, invalidated token,
    // and POD_REVOKE step log (0 rows of Org B).
    let ctx_o = TenantPrologueCtx {
        tenant_id: TENANT_O.to_owned(),
        org_id: ORG_O.to_owned(),
        actor_id: OWNER_O.to_owned(),
        active_persona: "OWNER".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
        sandbox: false,
        placement_epoch: 7,
    };
    let mut tx_o = begin_read_tx(&runtime_pool, &ctx_o)
        .await
        .map_err(|e| e.to_string())?;
    let o_seen_agt: Vec<(String, String)> =
        sqlx::query_as("SELECT id, status FROM public.agt_autonomy_grants ORDER BY id")
            .fetch_all(tx_o.conn())
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(o_seen_agt, vec![(AGT_O.to_owned(), "REVOKED".to_owned())]);
    let o_seen_tok: Vec<(String, String)> = sqlx::query_as(
        "SELECT token_id, status FROM public.partner_confirmation_tokens ORDER BY token_id",
    )
    .fetch_all(tx_o.conn())
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        o_seen_tok,
        vec![(TOK_O.to_owned(), "INVALIDATED".to_owned())]
    );
    let o_seen_log: Vec<(String, i64)> = sqlx::query_as(
        "SELECT step_name, engagement_epoch FROM public.partner_handover_step_log ORDER BY step_name",
    )
    .fetch_all(tx_o.conn())
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(o_seen_log, vec![("POD_REVOKE".to_owned(), 5)]);
    tx_o.commit().await.map_err(|e| e.to_string())?;

    // Unscoped runtime query without tenant/org GUCs must see 0 rows across all 3 FORCE RLS tables.
    let unscoped_rows: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM public.agt_autonomy_grants)
              + (SELECT COUNT(*) FROM public.partner_confirmation_tokens)
              + (SELECT COUNT(*) FROM public.partner_handover_step_log)",
    )
    .fetch_one(&runtime_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        unscoped_rows, 0,
        "FORCE RLS must return 0 rows without GUCs"
    );

    Ok(())
}

struct RestartablePg19 {
    container: String,
    port: u16,
    db: String,
    password: String,
}

impl RestartablePg19 {
    fn start() -> Result<Self, String> {
        let id = PrefixedUlid::generate("rst").map_err(|e| e.to_string())?;
        let container = format!("aifina-i39-restart-{id}");
        let db = "aifina_i39_restart".to_owned();
        let password = "aifina_super_pw".to_owned();
        let out = Command::new("docker")
            .args([
                "run",
                "-d",
                "--name",
                &container,
                "-e",
                &format!("POSTGRES_PASSWORD={password}"),
                "-e",
                &format!("POSTGRES_DB={db}"),
                "-p",
                "127.0.0.1::5432",
                "postgres:19.0-trixie",
                "-c",
                "password_encryption=scram-sha-256",
                "-c",
                "jit=off",
                "-c",
                "timezone=UTC",
            ])
            .output()
            .map_err(|e| format!("docker run failed: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        let mut srv = Self {
            container,
            port: 0,
            db,
            password,
        };
        srv.port = srv.wait_ready()?;
        Ok(srv)
    }

    fn restart(&mut self) -> Result<Duration, String> {
        let started = Instant::now();
        let out = Command::new("docker")
            .args(["restart", &self.container])
            .output()
            .map_err(|e| format!("docker restart failed: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        self.port = self.wait_ready()?;
        Ok(started.elapsed())
    }

    fn wait_ready(&self) -> Result<u16, String> {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let check = Command::new("docker")
                .args([
                    "exec",
                    "-e",
                    &format!("PGPASSWORD={}", self.password),
                    &self.container,
                    "psql",
                    "-h",
                    "127.0.0.1",
                    "-U",
                    "postgres",
                    "-d",
                    &self.db,
                    "-c",
                    "SELECT 1",
                ])
                .output()
                .map_err(|e| e.to_string())?;
            if check.status.success() {
                let port_out = Command::new("docker")
                    .args(["port", &self.container, "5432/tcp"])
                    .output()
                    .map_err(|e| e.to_string())?;
                if port_out.status.success() {
                    let addr: SocketAddr = String::from_utf8_lossy(&port_out.stdout)
                        .trim()
                        .parse()
                        .map_err(|e| format!("bad port: {e}"))?;
                    if TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_ok() {
                        return Ok(addr.port());
                    }
                }
            }
            if Instant::now() >= deadline {
                return Err(format!("timed out waiting for {}", self.container));
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    fn dsn(&self, user: &str, password: &str) -> String {
        format!(
            "postgres://{user}:{password}@127.0.0.1:{}/{}",
            self.port, self.db
        )
    }
}

impl Drop for RestartablePg19 {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", "-v", &self.container])
            .output();
    }
}

#[tokio::test]
async fn handover_survives_pg19_restart_and_preserves_idempotency() -> Result<(), String> {
    let mut pg = RestartablePg19::start()?;
    let admin_pool = connect_pool(&pg.dsn("postgres", "aifina_super_pw")).await?;
    bootstrap_schema_and_fixtures(&admin_pool).await?;

    let cp_pool = connect_pool(&pg.dsn("aifina_cp_runtime", "aifina_cp_pw")).await?;
    let runtime_pool = connect_pool(&pg.dsn("aifina_runtime", "aifina_rt_pw")).await?;
    let repo = build_repo(cp_pool.clone(), runtime_pool.clone());

    let committed = repo
        .initiate_cp_handover_bound(&req_o("h4"), &binding_c_v4())
        .await
        .map_err(|e| format!("pre-restart handover failed: {e}"))?;
    assert!(!committed.is_idempotent_replay);
    assert_eq!(committed.record.old_engagement_epoch, 4);
    assert_eq!(committed.record.new_engagement_epoch, 5);

    drop(repo);
    cp_pool.close().await;
    runtime_pool.close().await;
    admin_pool.close().await;

    // Real PostgreSQL 19 container restart (crash/recovery after CP COMMIT).
    let restart_elapsed = pg.restart()?;
    assert!(
        restart_elapsed < Duration::from_secs(30),
        "PG19 restart took unexpectedly long: {restart_elapsed:?}"
    );

    let admin_after = connect_pool(&pg.dsn("postgres", "aifina_super_pw")).await?;
    let cp_after = connect_pool(&pg.dsn("aifina_cp_runtime", "aifina_cp_pw")).await?;
    let runtime_after = connect_pool(&pg.dsn("aifina_runtime", "aifina_rt_pw")).await?;
    let repo_after = build_repo(cp_after, runtime_after);

    // Replay h4 after restart -> exact same handover_id, epoch 5, 3 outbox tasks.
    let replayed = repo_after
        .initiate_cp_handover_bound(&req_o("h4"), &binding_c_v4())
        .await
        .map_err(|e| format!("post-restart replay failed: {e}"))?;
    assert!(replayed.is_idempotent_replay);
    assert_eq!(replayed.record, committed.record);

    let steps = repo_after
        .read_handover_outbox_steps(&committed.record.handover_id)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(steps.len(), 3);

    // I43a read-only status snapshot SQL checks on live PG19 (exact key, id, latest, Org B isolation).
    let by_key = repo_after
        .read_handover_status_snapshot(ORG_O, Some("h4"), None)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "expected handover status snapshot by key".to_owned())?;
    assert_eq!(by_key.handover_id, committed.record.handover_id);
    assert_eq!(by_key.idempotency_key, "h4");
    assert_eq!(by_key.mchd_task_status, "MCHD_REVOKE_PENDING");
    assert_eq!(by_key.outbox_steps.len(), 3);
    assert!(!by_key.is_latest_history_lookup);
    assert!(by_key.grace_until_secs.is_some());
    assert_eq!(by_key.grace_until_secs, by_key.grant_grace_secs);

    let by_id = repo_after
        .read_handover_status_snapshot(ORG_O, None, Some(&committed.record.handover_id))
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "expected handover status snapshot by id".to_owned())?;
    assert_eq!(by_id.handover_id, committed.record.handover_id);
    assert!(!by_id.is_latest_history_lookup);

    let latest = repo_after
        .read_handover_status_snapshot(ORG_O, None, None)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "expected latest handover status snapshot".to_owned())?;
    assert!(latest.is_latest_history_lookup);

    let cross_org = repo_after
        .read_handover_status_snapshot(ORG_B, None, Some(&committed.record.handover_id))
        .await
        .map_err(|e| e.to_string())?;
    assert!(cross_org.is_none());

    // I43a live PG19 check for `read_handover_command_receipt` against `0002_data_plane_cmd_receipt_and_outbox.sql`:
    // nullable BIGINT `status_code` for IN_PROGRESS (NULL), COMPLETED (200), and FORCE RLS org isolation.
    let sha_a = "a".repeat(64);
    let sha_b = "b".repeat(64);
    sqlx::query(
        "INSERT INTO public.cmd_receipt
             (id, org_id, command_type, idempotency_key, payload_sha256, status, status_code)
         VALUES
             ('rcp_01J00000000000000000000001', $1, 'partner.client.handover', 'h4:cmd', $3, 'COMPLETED', 200),
             ('rcp_01J00000000000000000000002', $1, 'partner.client.handover', 'h4_pending:cmd', $3, 'IN_PROGRESS', NULL),
             ('rcp_01J00000000000000000000003', $2, 'partner.client.handover', 'b1:cmd', $4, 'COMPLETED', 200)",
    )
    .bind(ORG_O)
    .bind(ORG_B)
    .bind(&sha_a)
    .bind(&sha_b)
    .execute(&admin_after)
    .await
    .map_err(|e| format!("seed cmd_receipt failed: {e}"))?;

    let completed_rcp = repo_after
        .read_handover_command_receipt(ORG_O, ACC_O, OWNER_O, "h4")
        .await
        .map_err(|e| format!("read COMPLETED cmd_receipt failed: {e}"))?
        .ok_or_else(|| "expected COMPLETED cmd_receipt for org O".to_owned())?;
    assert_eq!(completed_rcp.receipt_id, "rcp_01J00000000000000000000001");
    assert_eq!(completed_rcp.idempotency_key, "h4:cmd");
    assert_eq!(completed_rcp.command_type, "partner.client.handover");
    assert_eq!(completed_rcp.status, "COMPLETED");
    assert_eq!(completed_rcp.status_code, Some(200));

    let in_progress_rcp = repo_after
        .read_handover_command_receipt(ORG_O, ACC_O, OWNER_O, "h4_pending")
        .await
        .map_err(|e| format!("read IN_PROGRESS cmd_receipt failed: {e}"))?
        .ok_or_else(|| "expected IN_PROGRESS cmd_receipt for org O".to_owned())?;
    assert_eq!(in_progress_rcp.receipt_id, "rcp_01J00000000000000000000002");
    assert_eq!(in_progress_rcp.idempotency_key, "h4_pending:cmd");
    assert_eq!(in_progress_rcp.status, "IN_PROGRESS");
    assert_eq!(in_progress_rcp.status_code, None);

    let cross_org_rcp = repo_after
        .read_handover_command_receipt(ORG_B, ACC_B, OWNER_B, "h4")
        .await
        .map_err(|e| format!("cross-org read cmd_receipt failed: {e}"))?;
    assert!(
        cross_org_rcp.is_none(),
        "FORCE RLS must hide org O cmd_receipt from org B"
    );
    let foreign_key_from_o = repo_after
        .read_handover_command_receipt(ORG_O, ACC_O, OWNER_O, "b1")
        .await
        .map_err(|e| format!("org O read foreign cmd_receipt failed: {e}"))?;
    assert!(
        foreign_key_from_o.is_none(),
        "FORCE RLS must hide org B cmd_receipt from org O"
    );

    // New key after restart without active grant -> rejected 409 (no historical leak).
    let new_key_err = repo_after
        .initiate_cp_handover_bound(&req_o("h4_after_restart_new_key"), &binding_c_v4())
        .await
        .expect_err("new key after restart must be rejected");
    assert!(matches!(
        new_key_err,
        PartnerError::StaleEngagementConflict(_)
    ));

    // Connect H after restart and repeat old intent -> H stays ACTIVE.
    connect_firm_h(&admin_after).await?;
    let stale_err = repo_after
        .initiate_cp_handover_bound(&req_o("h4_after_restart_vs_h"), &binding_c_v4())
        .await
        .expect_err("stale intent after restart must not revoke H");
    assert!(matches!(
        stale_err,
        PartnerError::StaleEngagementConflict(_)
    ));
    let h_status: String =
        sqlx::query_scalar("SELECT status FROM aifina_cp.cp_partner_client_grant WHERE id = $1")
            .bind(GRANT_O_H)
            .fetch_one(&admin_after)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(h_status, "ACTIVE");

    Ok(())
}
