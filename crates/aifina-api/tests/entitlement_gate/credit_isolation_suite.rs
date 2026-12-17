//! Account and period isolation for AI credit reservations and TX1 leases.
//! - Cross-account operation-key isolation + owner/fingerprint/estimate conflict check
//! - Per-billing-month credit budgets (month rollover/expiry never corrupts current month)
//! - TX1 lease ownership, expiry rejection, superseded token rejection, and TTL clamping

use std::sync::Arc;

use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use aifina_licensing::{CreditReserveRequest, CreditSettleRequest, Tx1LeaseBinding};
use aifina_store_pg::licensing::CreditReserveOutcome;
use aifina_store_pg::{
    IdempotentClaimOutcome, PerOrgTokenBucket, PgEntitlementStore, PlacementRouter,
    TenantAccountRecord, TenantPodRepo,
};
use hyper::{Method, StatusCode};
use serde_json::json;

use super::fixtures::{
    EntitlementPgHarness, build_signed_axlic, http_call, now_utc_secs, register_test_actors,
};

async fn claim_tx1(
    router: &PlacementRouter,
    adm: &PerOrgTokenBucket,
    ctx: &TenantCtx,
    ikey: &str,
    ttl: i64,
) -> Result<Tx1LeaseBinding, String> {
    let outcome = router
        .claim_idempotency_lease_tx1(
            ctx,
            adm,
            false,
            "POST /api/v1/ai/agent/reserve",
            ikey,
            &"b".repeat(64),
            now_utc_secs(),
            ttl,
        )
        .await
        .map_err(|e| e.to_string())?;
    match outcome {
        IdempotentClaimOutcome::ClaimedFresh {
            cmd_receipt_id,
            lease_token,
        }
        | IdempotentClaimOutcome::StolenExpired {
            cmd_receipt_id,
            lease_token,
        } => Ok(Tx1LeaseBinding {
            cmd_receipt_id,
            lease_token,
            deadline_epoch_secs: None,
        }),
        other => Err(format!("unexpected TX1 claim outcome: {other:?}")),
    }
}

async fn reserve_call(
    store: &PgEntitlementStore,
    ctx: &TenantCtx,
    spec: (&str, &str, &str, &str, i64),
    tx1: Option<Tx1LeaseBinding>,
) -> Result<CreditReserveOutcome, aifina_core::ProblemDetails> {
    let (ym, plan, step, fp, est) = spec;
    let req = CreditReserveRequest {
        org_id: ctx.org_id.to_string(),
        tenant_account_id: ctx.tenant_id.to_string(),
        billing_month: ym.to_owned(),
        plan_id: plan.to_owned(),
        step: step.to_owned(),
        request_fingerprint: fp.to_owned(),
        max_estimated_minor: est,
        requested_ttl_secs: 300,
        tx1_binding: tx1,
    };
    store.reserve_ai_credits(ctx, &req).await
}

async fn seed_second_account(
    h: &EntitlementPgHarness,
    db_name: &str,
    ten_b: &TenantId,
    org_b: &OrgId,
) -> Result<(), String> {
    TenantPodRepo::upsert_tenant_account(
        &h.su,
        &TenantAccountRecord {
            id: ten_b.to_string(),
            owner_identity_id: "usr_01J00000000000000000000755".to_owned(),
            external_flex_account_uuid: None,
            display_name: "Second Tenant Account".to_owned(),
            tier_plan: "STANDARD".to_owned(),
            holding_affinity_hex: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement
             (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank, placement_epoch, freeze_state)
         VALUES ($1, $2, $3, $4, 0, 1, 1, 'ACTIVE') ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_b.as_str())
    .bind(ten_b.as_str())
    .bind(&h.pod_id)
    .bind(db_name)
    .execute(&h.su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.core_organization
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
         VALUES ($1, 1000, 'Org B', 'RU', 'RUB', 'LEGAL_ENTITY', $2, 1, 'ACTIVE', '{}') ON CONFLICT (id) DO NOTHING",
    )
    .bind(org_b.as_str())
    .bind(ten_b.as_str())
    .execute(&h.su)
    .await
    .map_err(|e| e.to_string())?;
    let mut tx = h.su.begin().await.map_err(|e| e.to_string())?;
    sqlx::query(
        "SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)",
    )
    .bind(org_b.as_str())
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.sys_org_local_epoch (org_id, active_epoch, write_fenced, cdc_capture_on, effect_admission_open, updated_at)
         VALUES ($1, 1, FALSE, FALSE, TRUE, 1000) ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_b.as_str())
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.sys_runtime_lineage (org_id, origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at)
         VALUES ($1, 'lin_p26_b', 'lin_p26_b', 1, 0, 'hlc_1', FALSE, 'CLEAN', 1000) ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_b.as_str())
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}

#[tokio::test]
async fn credit_reservations_isolate_accounts_monthly_balances_and_lease_owners()
-> Result<(), String> {
    let h = EntitlementPgHarness::start("aifina_p26_r2_cred").await?;
    let db_name =
        h.pg.odyssey_runtime_dsn()
            .rsplit('/')
            .next()
            .unwrap_or("aifina_p26_r2_cred")
            .to_owned();
    let ten_b = TenantId::parse("ten_01J00000000000000000000755").map_err(|e| e.to_string())?;
    let org_b = OrgId::parse("org_01J00000000000000000000755").map_err(|e| e.to_string())?;
    seed_second_account(&h, &db_name, &ten_b, &org_b).await?;

    let (state, addr) = h.boot_server().await?;
    register_test_actors(&state, &ten_b, &org_b, "_b")?;
    let store = Arc::clone(state.entitlement_store.as_ref().ok_or("missing store")?);
    let router = state
        .placement_router
        .as_ref()
        .ok_or("missing placement_router")?;

    // Activate valid .axlic (limit = 500 minor/month) for BOTH Account A and Account B.
    for (ten, tok, idem) in [
        (h.ten_id.as_str(), "Bearer tok_admin", "idem_r2_cr_act_a_01"),
        (ten_b.as_str(), "Bearer tok_admin_b", "idem_r2_cr_act_b_01"),
    ] {
        let env = build_signed_axlic(
            ten,
            1,
            None,
            Some("2028-12"),
            &["app:accounting", "addon:ai_autopilot", "addon:ai_metered"],
            5,
            "500",
        )?;
        let (st, _, raw, _) = http_call(
            addr,
            Method::POST,
            "/api/v1/org/entitlements/activate-axlic",
            &[
                ("authorization", tok),
                ("x-human-actor-proof", "proof_hum_p26"),
                ("idempotency-key", idem),
            ],
            Some(json!({ "envelope": env })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "activate failed for {ten}: {raw}");
    }

    let ctx_a = TenantCtx {
        tenant_id: h.ten_id.clone(),
        org_id: h.org_1.clone(),
        actor_id: ActorId::parse("usr_01J00000000000000000000712").map_err(|e| e.to_string())?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse("ses_01J00000000000000000000712")
            .map_err(|e| e.to_string())?,
        active_role_id: "builtin.owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let ctx_b = TenantCtx {
        tenant_id: ten_b.clone(),
        org_id: org_b.clone(),
        ..ctx_a.clone()
    };
    let adm = &state.admission_control;

    // --- BLOCKER 5: Cross-account isolation & mismatch conflict ---
    let tx1_a1 = claim_tx1(router, adm, &ctx_a, "idem_r2_b5_a1_000001", 300).await?;
    let tx1_b1 = claim_tx1(router, adm, &ctx_b, "idem_r2_b5_b1_000001", 300).await?;
    let spec_shared = ("2026-12", "shared_plan_x", "step_1", "fp_same", 200);
    let res_a = reserve_call(&store, &ctx_a, spec_shared, Some(tx1_a1.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let res_b = reserve_call(&store, &ctx_b, spec_shared, Some(tx1_b1))
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(res_a.operation_key_uuid, res_b.operation_key_uuid);
    assert_ne!(res_a.lease_token, res_b.lease_token);
    assert!(!res_b.idempotent_replayed);

    let replay_a = reserve_call(&store, &ctx_a, spec_shared, Some(tx1_a1.clone()))
        .await
        .map_err(|e| e.to_string())?;
    assert!(replay_a.idempotent_replayed);
    assert_eq!(replay_a.lease_token, res_a.lease_token);

    let fp_err = reserve_call(
        &store,
        &ctx_a,
        ("2026-12", "shared_plan_x", "step_1", "fp_DIFFERENT", 200),
        Some(tx1_a1.clone()),
    )
    .await
    .err()
    .ok_or("different fingerprint must fail 409")?;
    assert_eq!(fp_err.status, 409);

    let est_err = reserve_call(
        &store,
        &ctx_a,
        ("2026-12", "shared_plan_x", "step_1", "fp_same", 250),
        Some(tx1_a1),
    )
    .await
    .err()
    .ok_or("different estimate must fail 409")?;
    assert_eq!(est_err.status, 409);

    let _ = store
        .settle_ai_credits(
            &ctx_a,
            &CreditSettleRequest {
                tenant_account_id: h.ten_id.to_string(),
                billing_month: "2026-12".to_owned(),
                operation_key: res_a.operation_key_uuid,
                lease_token: res_a.lease_token,
                actual_minor: 100,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    let settled_b = store
        .settle_ai_credits(
            &ctx_b,
            &CreditSettleRequest {
                tenant_account_id: ten_b.to_string(),
                billing_month: "2026-12".to_owned(),
                operation_key: res_b.operation_key_uuid,
                lease_token: res_b.lease_token,
                actual_minor: 150,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(settled_b.ledger.spent_minor, 150);

    // --- BLOCKER 6: Per-month budget isolation ---
    let tx1_nov = claim_tx1(router, adm, &ctx_a, "idem_r2_b6_nov_00001", 300).await?;
    let tx1_dec = claim_tx1(router, adm, &ctx_a, "idem_r2_b6_dec_00001", 300).await?;
    let res_nov = reserve_call(
        &store,
        &ctx_a,
        ("2026-11", "plan_month", "step_nov", "fp_nov", 200),
        Some(tx1_nov),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(res_nov.ledger.reserved_minor, 200);
    assert_eq!(res_nov.ledger.spent_minor, 0);

    let res_dec = reserve_call(
        &store,
        &ctx_a,
        ("2026-12", "plan_month", "step_dec", "fp_dec", 300),
        Some(tx1_dec),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(res_dec.ledger.reserved_minor, 300);
    assert_eq!(res_dec.ledger.spent_minor, 100);

    sqlx::query(
        "UPDATE aifina_cp.cp_account_ai_credit_reservation
         SET lease_expires_at = now() - interval '15 seconds'
         WHERE tenant_account_id = $1 AND period_ym = '2026-11' AND operation_key_uuid = $2",
    )
    .bind(h.ten_id.as_str())
    .bind(&res_nov.operation_key_uuid)
    .execute(&h.su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        store
            .expire_release_stale_credit_leases()
            .await
            .map_err(|e| e.to_string())?,
        1
    );

    let nov_after = store
        .current_credit_ledger_for_period(&ctx_a, h.ten_id.as_str(), "2026-11", 500)
        .await
        .map_err(|e| e.to_string())?;
    let dec_after = store
        .current_credit_ledger_for_period(&ctx_a, h.ten_id.as_str(), "2026-12", 500)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(nov_after.reserved_minor, 0);
    assert_eq!(dec_after.reserved_minor, 300);
    assert_eq!(dec_after.spent_minor, 100);

    let tx1_over = claim_tx1(router, adm, &ctx_a, "idem_r2_b6_over_0001", 300).await?;
    let over_err = reserve_call(
        &store,
        &ctx_a,
        ("2026-12", "plan_month", "step_over", "fp_over", 150),
        Some(tx1_over),
    )
    .await
    .err()
    .ok_or("overdraft in 2026-12 must fail 402")?;
    assert_eq!(over_err.status, 402);

    // --- BLOCKER 7: TX1 lease ownership, expiry, and TTL clamping ---
    let no_tx1_err = reserve_call(
        &store,
        &ctx_a,
        ("2027-01", "plan_tx1", "step_no_tx1", "fp_no_tx1", 50),
        None,
    )
    .await
    .err()
    .ok_or("missing tx1_binding must fail 409")?;
    assert_eq!(no_tx1_err.status, 409);

    let live_tx1 = claim_tx1(router, adm, &ctx_a, "idem_r2_b7_live_0001", 20).await?;
    let bad_tok = Tx1LeaseBinding {
        cmd_receipt_id: live_tx1.cmd_receipt_id.clone(),
        lease_token: "superseded_old_token".to_owned(),
        deadline_epoch_secs: None,
    };
    let bad_tok_err = reserve_call(
        &store,
        &ctx_a,
        ("2027-01", "plan_tx1", "step_bad_tok", "fp_bad_tok", 50),
        Some(bad_tok),
    )
    .await
    .err()
    .ok_or("superseded TX1 lease_token must fail 409")?;
    assert_eq!(bad_tok_err.status, 409);

    let clamped = reserve_call(
        &store,
        &ctx_a,
        ("2027-01", "plan_tx1", "step_clamped", "fp_clamped", 50),
        Some(live_tx1.clone()),
    )
    .await
    .map_err(|e| e.to_string())?;
    let ttl_rem_secs: i64 = sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM (lease_expires_at - now()))::BIGINT
         FROM aifina_cp.cp_account_ai_credit_reservation
         WHERE tenant_account_id = $1 AND period_ym = '2027-01' AND operation_key_uuid = $2",
    )
    .bind(h.ten_id.as_str())
    .bind(&clamped.operation_key_uuid)
    .fetch_one(&h.su)
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        ttl_rem_secs <= 25,
        "TTL must clamp to TX1 deadline (~20s), got {ttl_rem_secs}s"
    );

    let mut exp_tx = h.su.begin().await.map_err(|e| e.to_string())?;
    sqlx::query(
        "SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)",
    )
    .bind(h.org_1.as_str())
    .execute(&mut *exp_tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "UPDATE public.cmd_receipt SET lease_until_epoch_secs = 1 WHERE org_id = $1 AND id = $2",
    )
    .bind(h.org_1.as_str())
    .bind(&live_tx1.cmd_receipt_id)
    .execute(&mut *exp_tx)
    .await
    .map_err(|e| e.to_string())?;
    exp_tx.commit().await.map_err(|e| e.to_string())?;
    let exp_err = reserve_call(
        &store,
        &ctx_a,
        ("2027-01", "plan_tx1", "step_exp_tx1", "fp_exp_tx1", 50),
        Some(live_tx1),
    )
    .await
    .err()
    .ok_or("expired TX1 lease must fail 409")?;
    assert_eq!(exp_err.status, 409);
    Ok(())
}
