//! Live PostgreSQL 19 integration test for pod `POD_REVOKE` cutover recovery & fencing:
//! - Rejects wrong target (`org_id`, `tenant_account_id`, `partner_firm_id`, `revoked_grant_id`,
//!   `new_engagement_epoch`, missing `handover_id`) BEFORE touching pod or CP journals.
//! - Interrupts after pod TX2 commit and BEFORE Control Plane acknowledgement (`pod_revoked`).
//! - Confirms stale epoch-4 autonomy grants & confirmation tokens are closed/rejected (409),
//!   while neighbor Org B and Org O's new epoch-5 / candidate firm H records remain untouched.
//! - Replays `(handover_id, new_engagement_epoch, 'POD_REVOKE')` idempotently and verifies
//!   exactly one `POD_REVOKE` row in `public.partner_handover_step_log` and completed CP outbox.
//! - Checks deferred `axioma.authz_valid_until` expiry rolls back pod TX2 without advancing CP.

use std::sync::Arc;
use std::time::Instant;

use aifina_partners::PartnerError;
use aifina_partners::client_handover::{HandoverRequest, PartnerHandoverRepository as _};
use aifina_store_pg::control_plane::apply_control_plane_migrations;
use aifina_store_pg::{
    DATA_PLANE_P27_PARTNER_TX2_DDL_SQL, HandoverIntentBinding, PgPartnerHandoverRepository,
    PlacementRouter, TenantPrologueCtx, begin_read_tx, begin_write_tx,
    verify_and_consume_confirmation_token_in_tx, verify_autonomy_grant_in_tx,
    with_authz_valid_until_ms,
};
use aifina_testkit::TestPg19;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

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

const TENANT_O: &str = "ten_01J00000000000000000001010";
const TENANT_B: &str = "ten_01J00000000000000000001020";
const ACC_O: &str = "acc_01J00000000000000000001010";
const ACC_B: &str = "acc_01J00000000000000000001020";
const ORG_O: &str = "org_01J00000000000000000001010";
const ORG_B: &str = "org_01J00000000000000000001020";
const OWNER_O: &str = "usr_01J00000000000000000001010";
const OWNER_B: &str = "usr_01J00000000000000000001020";
const FIRM_C: &str = "prt_01J00000000000000000001030";
const FIRM_H: &str = "prt_01J00000000000000000001040";
const FIRM_C_OWNER: &str = "usr_01J00000000000000000001031";
const FIRM_H_OWNER: &str = "usr_01J00000000000000000001041";
const GRANT_O_C: &str = "grt_01J00000000000000000001050";
const GRANT_B_C: &str = "grt_01J00000000000000000001051";
const GRANT_O_H: &str = "grt_01J00000000000000000001052";
const AGT_O_V4: &str = "agp_01J00000000000000000001070";
const AGT_B_V4: &str = "agp_01J00000000000000000001071";
const AGT_O_V5_H: &str = "agp_01J00000000000000000001072";
const TOK_O_V4: &str = "pct_01J00000000000000000001080";
const TOK_B_V4: &str = "pct_01J00000000000000000001081";
const TOK_O_V5: &str = "pct_01J00000000000000000001082";

async fn connect_pool(dsn: &str) -> Result<PgPool, String> {
    PgPoolOptions::new()
        .max_connections(8)
        .connect(dsn)
        .await
        .map_err(|e| format!("connect failed: {e}"))
}

async fn bootstrap(admin_pool: &PgPool) -> Result<(), String> {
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
    sqlx::raw_sql(DATA_PLANE_P27_PARTNER_TX2_DDL_SQL)
        .execute(admin_pool)
        .await
        .map_err(|e| format!("partner tx2 ddl failed: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_pod_catalog
             (pod_id, tier_kind, odyssey_rw_endpoint, odyssey_ro_endpoint,
              direct_pg_migrator_dsn_ref, capacity_max_orgs, active_orgs_count, status)
         VALUES ('pod_01', 'SHARED_POD', 'postgres://pod_01/rw', 'postgres://pod_01/ro',
                 'postgres://pod_01/mig', 500, 2, 'ONLINE_ACCEPTING')",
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
             VALUES ($1, $2, $3, 'PRO')",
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
             VALUES ($1, $2, 'pod_01', 'aifina_pod_01', 7, 'ACTIVE')",
        )
        .bind(org)
        .bind(acc)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO aifina_cp.cp_org_eio_verification (org_id, identity_id, egrul_verified)
             VALUES ($1, $2, TRUE)",
        )
        .bind(org)
        .bind(owner)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    for (firm, owner, slug, name, bucket) in [
        (FIRM_C, FIRM_C_OWNER, "firm-c", "Outsourcer C", 10_i32),
        (FIRM_H, FIRM_H_OWNER, "firm-h", "Candidate H", 20_i32),
    ] {
        sqlx::query(
            "INSERT INTO aifina_cp.cp_partner_firm
                 (id, owner_identity_id, slug, brand_name, affinity_bucket, status)
             VALUES ($1, $2, $3, $4, $5, 'ACTIVE')",
        )
        .bind(firm)
        .bind(owner)
        .bind(slug)
        .bind(name)
        .bind(bucket)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    for (grant_id, firm, acc, org, epoch) in [
        (GRANT_O_C, FIRM_C, ACC_O, ORG_O, 4_i64),
        (GRANT_B_C, FIRM_C, ACC_B, ORG_B, 4_i64),
    ] {
        sqlx::query(
            "INSERT INTO aifina_cp.cp_partner_client_grant
                 (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode,
                  status, engagement_epoch)
             VALUES ($1, $2, $3, $4, 'COLLABORATIVE', 'direct', 'ACTIVE', $5)",
        )
        .bind(grant_id)
        .bind(firm)
        .bind(acc)
        .bind(org)
        .bind(epoch)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;
    }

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

    for (agt, tenant, org, issuer, eng, epoch) in [
        (AGT_O_V4, TENANT_O, ORG_O, FIRM_C_OWNER, GRANT_O_C, 4_i64),
        (AGT_B_V4, TENANT_B, ORG_B, FIRM_C_OWNER, GRANT_B_C, 4_i64),
        (AGT_O_V5_H, TENANT_O, ORG_O, FIRM_H_OWNER, GRANT_O_H, 5_i64),
    ] {
        sqlx::query(
            "INSERT INTO public.agt_autonomy_grants
                 (id, tenant_id, org_id, issuer_identity_id, issuer_engagement_id, engagement_epoch, status)
             VALUES ($1, $2, $3, $4, $5, $6, 'ACTIVE')",
        )
        .bind(agt)
        .bind(tenant)
        .bind(org)
        .bind(issuer)
        .bind(eng)
        .bind(epoch)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    for (tok, tenant, org, epoch) in [
        (TOK_O_V4, TENANT_O, ORG_O, 4_i64),
        (TOK_B_V4, TENANT_B, ORG_B, 4_i64),
        (TOK_O_V5, TENANT_O, ORG_O, 5_i64),
    ] {
        sqlx::query(
            "INSERT INTO public.partner_confirmation_tokens
                 (token_id, tenant_id, org_id, engagement_epoch, status)
             VALUES ($1, $2, $3, $4, 'PREPARED')",
        )
        .bind(tok)
        .bind(tenant)
        .bind(org)
        .bind(epoch)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    Ok(())
}

fn build_repo(cp_pool: PgPool, runtime_pool: PgPool) -> PgPartnerHandoverRepository {
    let router = Arc::new(PlacementRouter::with_control_plane(cp_pool.clone()));
    router.register_pod_pools("pod_01", runtime_pool.clone(), runtime_pool);
    PgPartnerHandoverRepository::new(cp_pool, router)
}

#[tokio::test]
async fn pod_revoke_rejects_wrong_target_and_replays_after_interrupted_cp_ack() -> Result<(), String>
{
    let pg = TestPg19::start("handover-pod-revoke", "aifina_i40a", "aifina_super_pw")?;
    let admin_pool = connect_pool(&pg.dsn("aifina_i40a", "postgres", "aifina_super_pw")).await?;
    bootstrap(&admin_pool).await?;

    let cp_pool = connect_pool(&pg.dsn("aifina_i40a", "aifina_cp_runtime", "aifina_cp_pw")).await?;
    let runtime_pool =
        connect_pool(&pg.dsn("aifina_i40a", "aifina_runtime", "aifina_rt_pw")).await?;
    let repo = build_repo(cp_pool.clone(), runtime_pool.clone());

    let committed = repo
        .initiate_cp_handover_bound(
            &HandoverRequest {
                org_id: ORG_O.to_owned(),
                actor_id: OWNER_O.to_owned(),
                is_verified_eio: true,
                is_owner_or_ceo: true,
                idempotency_key: "h4_pod_revoke".to_owned(),
                now_secs: 1_796_600_000,
            },
            &HandoverIntentBinding {
                expected_partner_firm_id: Some(FIRM_C.to_owned()),
                expected_grant_id: Some(GRANT_O_C.to_owned()),
                expected_engagement_epoch: Some(4),
                intent: Some("TERMINATE_PARTNER_HANDOVER".to_owned()),
            },
        )
        .await
        .map_err(|e| format!("initiate_cp_handover_bound failed: {e}"))?
        .record;
    assert_eq!(committed.old_engagement_epoch, 4);
    assert_eq!(committed.new_engagement_epoch, 5);

    // 1. Wrong target variants must ALL fail before mutating pod or CP journals.
    let mut wrong_org = committed.clone();
    wrong_org.org_id = ORG_B.to_owned();
    let mut wrong_acc = committed.clone();
    wrong_acc.tenant_account_id = ACC_B.to_owned();
    let mut wrong_firm = committed.clone();
    wrong_firm.partner_firm_id = FIRM_H.to_owned();
    let mut wrong_grant = committed.clone();
    wrong_grant.revoked_grant_id = GRANT_B_C.to_owned();
    let mut wrong_epoch = committed.clone();
    wrong_epoch.new_engagement_epoch = 6;
    let mut missing_id = committed.clone();
    missing_id.handover_id = "hnd_01J00000000000000000009999".to_owned();

    for (label, bad) in [
        ("org_id", wrong_org),
        ("tenant_account_id", wrong_acc),
        ("partner_firm_id", wrong_firm),
        ("revoked_grant_id", wrong_grant),
        ("new_engagement_epoch", wrong_epoch),
        ("missing_handover_id", missing_id),
    ] {
        let err = repo
            .execute_pod_cutover(&bad)
            .await
            .expect_err(&format!("wrong target ({label}) must fail"));
        assert!(
            matches!(err, PartnerError::StaleEngagementConflict(_)),
            "expected StaleEngagementConflict for {label}, got {err:?}"
        );
    }

    // Verify neither pod nor CP journals moved after rejected wrong targets.
    let pod_logs_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM public.partner_handover_step_log")
            .fetch_one(&admin_pool)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(pod_logs_before, 0);
    let agt_o_before: String =
        sqlx::query_scalar("SELECT status FROM public.agt_autonomy_grants WHERE id = $1")
            .bind(AGT_O_V4)
            .fetch_one(&admin_pool)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(agt_o_before, "ACTIVE");
    let tok_o_before: String = sqlx::query_scalar(
        "SELECT status FROM public.partner_confirmation_tokens WHERE token_id = $1",
    )
    .bind(TOK_O_V4)
    .fetch_one(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(tok_o_before, "PREPARED");
    let cp_pod_revoked_before: bool = sqlx::query_scalar(
        "SELECT pod_revoked FROM aifina_cp.cp_partner_handover WHERE handover_id = $1",
    )
    .bind(&committed.handover_id)
    .fetch_one(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert!(!cp_pod_revoked_before);

    // 2. Expired authz_valid_until rolls back pod TX2 without advancing step log or CP.
    let rollback_err =
        with_authz_valid_until_ms(Some(1_000), repo.execute_pod_revoke_step(&committed))
            .await
            .expect_err("expired authz_valid_until must abort pod TX2 commit");
    assert!(
        matches!(rollback_err, PartnerError::Backend(ref m) if m.contains("ERR_AUTHZ_VALID_UNTIL_EXPIRED") || m.contains("commit failed")),
        "unexpected error: {rollback_err:?}"
    );
    let pod_logs_after_rb: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM public.partner_handover_step_log")
            .fetch_one(&admin_pool)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(pod_logs_after_rb, 0);

    // 3. Interrupt after pod TX2 COMMIT and BEFORE CP acknowledgement.
    let outcome_1 = repo
        .execute_pod_revoke_step(&committed)
        .await
        .map_err(|e| format!("execute_pod_revoke_step failed: {e}"))?;
    assert_eq!(outcome_1.tenant_id, TENANT_O);
    assert_eq!(outcome_1.revoked_grants, 1);
    assert_eq!(outcome_1.invalidated_tokens, 1);
    assert!(outcome_1.step_logged);

    // CP MUST still show pod_revoked=false and outbox POD_REVOKE=PENDING right after interruption.
    let cp_pod_revoked_mid: bool = sqlx::query_scalar(
        "SELECT pod_revoked FROM aifina_cp.cp_partner_handover WHERE handover_id = $1",
    )
    .bind(&committed.handover_id)
    .fetch_one(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert!(!cp_pod_revoked_mid);
    let mid_steps = repo
        .read_handover_outbox_steps(&committed.handover_id)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        mid_steps
            .iter()
            .find(|s| s.step_name == "POD_REVOKE")
            .map(|s| s.status.as_str()),
        Some("PENDING")
    );

    // Verify TX2 enforcement rejects old epoch-4 grant & token even while CP ack is pending.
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
    let mut tx_check = begin_write_tx(&runtime_pool, &ctx_o)
        .await
        .map_err(|e| e.to_string())?;
    assert!(
        verify_autonomy_grant_in_tx(&mut tx_check, Some(&cp_pool), ORG_O, AGT_O_V4)
            .await
            .is_err()
    );
    assert!(
        verify_and_consume_confirmation_token_in_tx(&mut tx_check, Some(&cp_pool), ORG_O, TOK_O_V4)
            .await
            .is_err()
    );
    tx_check.rollback().await.map_err(|e| e.to_string())?;

    // 4. Fresh repository instance (simulating second worker process) replays full cutover.
    let started = Instant::now();
    let repo_replay = build_repo(cp_pool.clone(), runtime_pool.clone());
    let outcome_2 = repo_replay
        .execute_pod_revoke_step(&committed)
        .await
        .map_err(|e| format!("replay execute_pod_revoke_step failed: {e}"))?;
    assert_eq!(outcome_2.revoked_grants, 0);
    assert_eq!(outcome_2.invalidated_tokens, 0);
    assert!(!outcome_2.step_logged);
    repo_replay
        .mark_cp_pod_revoked(&committed)
        .await
        .map_err(|e| format!("mark_cp_pod_revoked failed: {e}"))?;
    let recovery_ms = started.elapsed().as_millis();
    assert!(
        recovery_ms < 5_000,
        "unexpected recovery time: {recovery_ms}ms"
    );

    // Re-running full execute_pod_cutover is idempotent (still 1 POD_REVOKE row, COMPLETED outbox).
    repo_replay
        .execute_pod_cutover(&committed)
        .await
        .map_err(|e| format!("second replay execute_pod_cutover failed: {e}"))?;

    // 5. Re-read final state: Org O v4 closed, Org B & Org O v5 / firm H untouched, 1 step log.
    let pod_logs_final: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT org_id, engagement_epoch, step_name FROM public.partner_handover_step_log ORDER BY org_id",
    )
    .fetch_all(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        pod_logs_final,
        vec![(ORG_O.to_owned(), 5, "POD_REVOKE".to_owned())]
    );

    let agt_states: Vec<(String, String)> =
        sqlx::query_as("SELECT id, status FROM public.agt_autonomy_grants ORDER BY id")
            .fetch_all(&admin_pool)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(
        agt_states,
        vec![
            (AGT_O_V4.to_owned(), "REVOKED".to_owned()),
            (AGT_B_V4.to_owned(), "ACTIVE".to_owned()),
            (AGT_O_V5_H.to_owned(), "ACTIVE".to_owned()),
        ]
    );

    let tok_states: Vec<(String, String)> = sqlx::query_as(
        "SELECT token_id, status FROM public.partner_confirmation_tokens ORDER BY token_id",
    )
    .fetch_all(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        tok_states,
        vec![
            (TOK_O_V4.to_owned(), "INVALIDATED".to_owned()),
            (TOK_B_V4.to_owned(), "PREPARED".to_owned()),
            (TOK_O_V5.to_owned(), "PREPARED".to_owned()),
        ]
    );

    let cp_pod_revoked_after: bool = sqlx::query_scalar(
        "SELECT pod_revoked FROM aifina_cp.cp_partner_handover WHERE handover_id = $1",
    )
    .bind(&committed.handover_id)
    .fetch_one(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert!(cp_pod_revoked_after);

    let after_steps = repo_replay
        .read_handover_outbox_steps(&committed.handover_id)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        after_steps
            .iter()
            .find(|s| s.step_name == "POD_REVOKE")
            .map(|s| s.status.as_str()),
        Some("COMPLETED")
    );
    assert_eq!(
        after_steps
            .iter()
            .find(|s| s.step_name == "KEK_REWRAP")
            .map(|s| s.status.as_str()),
        Some("PENDING")
    );

    // Double-check runtime read under Org B cannot see Org O's step log.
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
    let b_logs: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM public.partner_handover_step_log")
            .fetch_one(tx_b.conn())
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(b_logs, 0);
    tx_b.commit().await.map_err(|e| e.to_string())?;

    eprintln!(
        "I40a pod_revoke metrics: revoked_grants_1={}, invalidated_tokens_1={}, revoked_grants_2={}, invalidated_tokens_2={}, recovery_ms={}",
        outcome_1.revoked_grants,
        outcome_1.invalidated_tokens,
        outcome_2.revoked_grants,
        outcome_2.invalidated_tokens,
        recovery_ms
    );

    Ok(())
}
