//! P2.6 §4.7 E2E suite: ControLLM concurrent last-credit races, expired lease takeover,
//! SETTLE vs EXPIRE_RELEASE after restart, and concurrent `maxActiveOrgs` open `close_run` protection.

use std::sync::Arc;

use aifina_core::{ActorId, ActorKind, CommandReceiptId, SessionId, TenantCtx};
use aifina_licensing::{CreditReserveRequest, CreditSettleRequest, Tx1LeaseBinding};
use aifina_store_pg::licensing::PgEntitlementStore;
use aifina_store_pg::licensing::state_apply::sync_account_org_quotas_cp_and_pod;
use aifina_store_pg::{IdempotentClaimOutcome, PerOrgTokenBucket, PlacementRouter};
use serde_json::json;

async fn claim_tx1_lease(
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
            &"a".repeat(64),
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

use super::fixtures::{EntitlementPgHarness, build_signed_axlic, http_call, now_utc_secs};
use hyper::{Method, StatusCode};

#[tokio::test]
async fn controllm_concurrent_credit_race_expire_release_and_max_orgs_quota() -> Result<(), String>
{
    let h = EntitlementPgHarness::start("aifina_p26_credits").await?;
    let (state1, addr1) = h.boot_server().await?;
    let now_s = now_utc_secs();

    // 1. Activate signed .axlic with `monthlyAiCreditsMinor = "500"` & `maxActiveOrgs = 2`.
    let env1 = build_signed_axlic(
        h.ten_id.as_str(),
        1,
        None,
        Some("2028-12"),
        &["app:accounting", "addon:ai_autopilot", "addon:ai_metered"],
        2,
        "500",
    )?;
    let (st_act, _, _, _) = http_call(
        addr1,
        Method::POST,
        "/api/v1/org/entitlements/activate-axlic",
        &[
            ("authorization", "Bearer tok_admin"),
            ("x-human-actor-proof", "proof_hum_p26"),
            ("idempotency-key", "idem_p26_c_act1_00000001"),
        ],
        Some(json!({ "envelope": env1 })),
    )
    .await?;
    assert_eq!(st_act, StatusCode::OK);

    let store1 = Arc::clone(state1.entitlement_store.as_ref().ok_or("missing store1")?);
    let ctx = TenantCtx {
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

    // 2. Concurrent last-credit race: 8 parallel tasks each obtain a durable TX1 lease and try
    // RESERVE(300) against 500 limit. Strictly 1 must succeed; 7 must receive 402 `CAP_EXCEEDED`.
    let router1 = state1
        .placement_router
        .as_ref()
        .ok_or("missing placement_router")?;
    let mut tx1_bindings = Vec::with_capacity(8);
    for i in 0..8usize {
        tx1_bindings.push(
            claim_tx1_lease(
                router1,
                &state1.admission_control,
                &ctx,
                &format!("idem_p26_race_tx1_0000{i}"),
                300,
            )
            .await?,
        );
    }
    let mut handles = Vec::with_capacity(8);
    for (i, tx1_b) in tx1_bindings.into_iter().enumerate() {
        let s = Arc::clone(&store1);
        let c = ctx.clone();
        handles.push(tokio::spawn(async move {
            s.reserve_ai_credits(
                &c,
                &CreditReserveRequest {
                    org_id: c.org_id.as_str().to_owned(),
                    tenant_account_id: c.tenant_id.as_str().to_owned(),
                    billing_month: "2026-12".to_owned(),
                    plan_id: "plan_race".to_owned(),
                    step: format!("step_{i}"),
                    request_fingerprint: format!("fp_{i}"),
                    max_estimated_minor: 300,
                    requested_ttl_secs: 300,
                    tx1_binding: Some(tx1_b),
                },
            )
            .await
        }));
    }

    let mut winners = Vec::new();
    let mut exhausted_count = 0usize;
    for hdl in handles {
        match hdl.await.map_err(|e| e.to_string())? {
            Ok(res) => winners.push(res),
            Err(prob) => {
                assert_eq!(prob.status, 402, "expected 402 exhausted, got {prob:?}");
                assert_eq!(prob.code, "CAP_EXCEEDED");
                assert!(
                    prob.violations.iter().any(|v| v.code == "CAP_EXCEEDED"),
                    "must cite CAP_EXCEEDED"
                );
                exhausted_count += 1;
            }
        }
    }
    assert_eq!(
        winners.len(),
        1,
        "strictly 1 concurrent reserve may win the last 300 credits"
    );
    assert_eq!(exhausted_count, 7);
    let win = &winners[0];

    // 3. An unknown lease cannot reveal a reservation on SETTLE -> 404; valid SETTLE(120) -> reserved=0, spent=120.
    let foreign_err = store1
        .settle_ai_credits(
            &ctx,
            &CreditSettleRequest {
                tenant_account_id: h.ten_id.to_string(),
                billing_month: "2026-12".to_owned(),
                operation_key: win.operation_key_uuid.clone(),
                lease_token: "lt_foreign_token".to_owned(),
                actual_minor: 120,
            },
        )
        .await
        .err()
        .ok_or_else(|| "foreign lease_token must fail SETTLE".to_owned())?;
    assert_eq!(foreign_err.status, 404);
    assert_eq!(foreign_err.code, "aifina.validation.not_found");

    let settle_ok = store1
        .settle_ai_credits(
            &ctx,
            &CreditSettleRequest {
                tenant_account_id: h.ten_id.to_string(),
                billing_month: "2026-12".to_owned(),
                operation_key: win.operation_key_uuid.clone(),
                lease_token: win.lease_token.clone(),
                actual_minor: 120,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(settle_ok.ledger.reserved_minor, 0);
    assert_eq!(settle_ok.ledger.spent_minor, 120);

    // 4. Reserve 200 for step_exp, backdate lease_expires_at in DB, restart server & run EXPIRE_RELEASE!
    let exp_tx1 = claim_tx1_lease(
        router1,
        &state1.admission_control,
        &ctx,
        "idem_p26_exp_tx1_000001",
        300,
    )
    .await?;
    let exp_res = store1
        .reserve_ai_credits(
            &ctx,
            &CreditReserveRequest {
                org_id: h.org_1.to_string(),
                tenant_account_id: h.ten_id.to_string(),
                billing_month: "2026-12".to_owned(),
                plan_id: "plan_exp".to_owned(),
                step: "step_exp".to_owned(),
                request_fingerprint: "fp_exp".to_owned(),
                max_estimated_minor: 200,
                requested_ttl_secs: 300,
                tx1_binding: Some(exp_tx1),
            },
        )
        .await
        .map_err(|e| e.to_string())?;

    sqlx::query(
        "UPDATE aifina_cp.cp_account_ai_credit_reservation
         SET lease_expires_at = now() - interval '10 seconds'
         WHERE operation_key_uuid = $1",
    )
    .bind(&exp_res.operation_key_uuid)
    .execute(&h.su)
    .await
    .map_err(|e| e.to_string())?;

    // Simulated server restart: Server 2 startup sweep calls `expire_release_stale_credit_leases`.
    let (state2, _) = h.boot_server().await?;
    let store2 = state2.entitlement_store.as_ref().ok_or("missing store2")?;
    let released = store2
        .expire_release_stale_credit_leases()
        .await
        .map_err(|e| e.to_string())?;
    assert!(released >= 1, "restart sweep must reclaim expired lease");

    // A delayed provider receipt is charged once to the original wallet,
    // including after expiry and when retried from a later billing month.
    let mut late = CreditSettleRequest {
        tenant_account_id: h.ten_id.to_string(),
        billing_month: "2027-01".to_owned(),
        operation_key: exp_res.operation_key_uuid,
        lease_token: exp_res.lease_token,
        actual_minor: 50,
    };
    for _ in 0..2 {
        let result = store2
            .settle_ai_credits(&ctx, &late)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(result.ledger.reserved_minor, 0);
        assert_eq!(result.ledger.spent_minor, 170);
    }
    late.actual_minor += 1;
    let conflict = store2
        .settle_ai_credits(&ctx, &late)
        .await
        .err()
        .ok_or("changed receipt must fail")?;
    assert_eq!(conflict.status, 409);
    let totals: (i64, i64) = sqlx::query_as(
        "SELECT reserved_minor,spent_minor FROM aifina_cp.cp_account_ai_credit_budget WHERE tenant_account_id=$1 AND period_ym='2026-12'",
    ).bind(h.ten_id.as_str()).fetch_one(&h.su).await.map_err(|e| e.to_string())?;
    assert_eq!(totals, (0, 170));

    // 5. maxActiveOrgs = 1 protects Org 1 (has OPEN close_run despite higher quota_rank=10) and demotes Org 2!
    let cr_id = PgEntitlementStore::deterministic_ulid("lic", "close_run_org1");
    sqlx::query(
        "INSERT INTO public.lic_close_run_admission (id, org_id, period_ym, close_run_id, status, opened_at)
         VALUES ($1, $2, '2026-12', 'cls_01J00000000000000000000001', 'OPEN', $3)
         ON CONFLICT (org_id, close_run_id) DO NOTHING",
    )
    .bind(&cr_id)
    .bind(h.org_1.as_str())
    .bind(now_s)
    .execute(&h.su)
    .await
    .map_err(|e| e.to_string())?;

    let ctx_org2 = TenantCtx {
        org_id: h.org_2.clone(),
        ..ctx.clone()
    };
    sync_account_org_quotas_cp_and_pod(&h.su, &h.su, &ctx_org2, 1, h.ten_id.as_str(), 1, now_s)
        .await
        .map_err(|e| e.to_string())?;
    sync_account_org_quotas_cp_and_pod(&h.su, &h.su, &ctx, 1, h.ten_id.as_str(), 1, now_s)
        .await
        .map_err(|e| e.to_string())?;
    let org1_demoted: bool = sqlx::query_scalar(
        "SELECT over_quota_demoted FROM public.lic_org_scope_binding WHERE org_id = $1",
    )
    .bind(h.org_1.as_str())
    .fetch_one(&h.su)
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        !org1_demoted,
        "Org 1 with open close_run MUST remain protected"
    );
    let org2_demoted: bool = sqlx::query_scalar(
        "SELECT over_quota_demoted FROM public.lic_org_scope_binding WHERE org_id = $1",
    )
    .bind(h.org_2.as_str())
    .fetch_one(&h.su)
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        org2_demoted,
        "Org 2 without open close_run must be demoted over-quota"
    );
    Ok(())
}
