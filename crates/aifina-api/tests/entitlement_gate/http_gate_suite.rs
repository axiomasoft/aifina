//! P2.6 §4.5 E2E suite: Axum 9-barrier gate, grace/read-only, INV-BILL-2, slots, and idempotency order.

use std::sync::atomic::Ordering;

use aifina_api::EntitlementsOpenApi;
use aifina_core::{ActorId, ActorKind, CommandReceiptId, SessionId, TenantCtx};
use aifina_ports::CommandEnvelope;
use hyper::{Method, StatusCode};
use serde_json::json;
use utoipa::OpenApi as _;

use super::fixtures::{
    EntitlementPgHarness, build_signed_axlic, http_call, iso_from_epoch, now_utc_secs,
};

#[tokio::test]
async fn http_9barrier_grace_readonly_inv_bill_2_slots_and_idempotency_order() -> Result<(), String>
{
    let ext_paths = &EntitlementsOpenApi::openapi().paths.paths;
    assert!(ext_paths.contains_key("/api/v1/org/entitlements"));
    assert!(ext_paths.contains_key("/api/v1/org/entitlements/activate-axlic"));
    let h = EntitlementPgHarness::start("aifina_p26_http").await?;
    let (state, addr) = h.boot_server().await?;
    let now_s = now_utc_secs();
    let hdr = |tok: &str| -> String { format!("Bearer {tok}") };

    // 0. /readyz passes with verified keys loaded, and fails 503 if readiness toggled false.
    let (st_ready, _, _, body_ready) = http_call(addr, Method::GET, "/readyz", &[], None).await?;
    assert_eq!(st_ready, StatusCode::OK);
    assert_eq!(body_ready["ready"], true);

    // 1. Before any .axlic is activated -> commercial write blocked with 402 read_only_grace_expired.
    let direction_body =
        json!({"id":"dir_01J00000000000000000000521","name":"Licensed payroll operations"});
    let auth_owner = hdr("tok_owner");
    let (st_unlic, _, raw_unlic, json_unlic) = http_call(
        addr,
        Method::POST,
        "/api/v1/metadata/commands/org.direction.create",
        &[
            ("authorization", &auth_owner),
            ("idempotency-key", "idem_p26_prelic_0000001"),
        ],
        Some(direction_body.clone()),
    )
    .await?;
    assert_eq!(
        st_unlic,
        StatusCode::PAYMENT_REQUIRED,
        "unlicensed write must return 402: {raw_unlic}"
    );
    assert_eq!(json_unlic["code"], "aifina.license.read_only_grace_expired");

    // INV-BILL-2: GET /api/v1/org/entitlements & XLSX export remain 200 OK even without active license!
    let (st_diag, _, _, j_diag) = http_call(
        addr,
        Method::GET,
        "/api/v1/org/entitlements",
        &[("authorization", &auth_owner)],
        None,
    )
    .await?;
    assert_eq!(st_diag, StatusCode::OK);
    assert_eq!(j_diag["reasonCode"], "NO_VERIFIED_AXLIC");

    let (st_xlsx, _, _, _) = http_call(
        addr,
        Method::POST,
        "/api/v1/reports/export/xlsx",
        &[
            ("authorization", &auth_owner),
            ("idempotency-key", "idem_p26_xlsx_prelic_01"),
        ],
        Some(json!({ "reportCode": "osv", "period": "2026-12" })),
    )
    .await?;
    assert_eq!(
        st_xlsx,
        StatusCode::OK,
        "export MUST stay 200 OK in read-only"
    );

    // 2. AI actor attempting activate-axlic MUST be rejected 403 ai_forbidden!
    let valid_env_2 = build_signed_axlic(
        h.ten_id.as_str(),
        2,
        Some(&iso_from_epoch(now_s + 86_400 * 60)),
        Some("2027-12"),
        &["app:accounting", "addon:ai_autopilot"],
        5,
        "100000",
    )?;
    let auth_ai = hdr("tok_ai");
    let (st_ai, _, raw_ai, _) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/entitlements/activate-axlic",
        &[
            ("authorization", &auth_ai),
            ("x-human-actor-proof", "proof_hum_p26"),
            ("idempotency-key", "idem_p26_ai_act_00000001"),
        ],
        Some(json!({ "envelope": valid_env_2.clone() })),
    )
    .await?;
    assert_eq!(
        st_ai,
        StatusCode::FORBIDDEN,
        "AI activate must return 403: {raw_ai}"
    );

    // 3. Human WITHOUT HumanActorProof -> 403; WITH invalid signature -> 403!
    let auth_admin = hdr("tok_admin");
    let (st_no_proof, _, _, _) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/entitlements/activate-axlic",
        &[
            ("authorization", &auth_admin),
            ("idempotency-key", "idem_p26_noproof_00001"),
        ],
        Some(json!({ "envelope": valid_env_2.clone() })),
    )
    .await?;
    assert_eq!(st_no_proof, StatusCode::FORBIDDEN);

    let mut bad_sig_env = valid_env_2.clone();
    bad_sig_env["signatureEd25519"] = json!(
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=="
    );
    let (st_bad_sig, _, _, _) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/entitlements/activate-axlic",
        &[
            ("authorization", &auth_admin),
            ("x-human-actor-proof", "proof_hum_p26"),
            ("idempotency-key", "idem_p26_badsig_0000001"),
        ],
        Some(json!({ "envelope": bad_sig_env })),
    )
    .await?;
    assert_eq!(st_bad_sig, StatusCode::FORBIDDEN);

    // 4. Activate valid seq=2 .axlic as authorized human -> 200 OK; commercial write -> 201!
    let (st_ok, _, raw_ok, j_ok) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/entitlements/activate-axlic",
        &[
            ("authorization", &auth_admin),
            ("x-human-actor-proof", "proof_hum_p26"),
            ("idempotency-key", "idem_p26_act_seq2_00001"),
        ],
        Some(json!({ "envelope": valid_env_2 })),
    )
    .await?;
    assert_eq!(st_ok, StatusCode::OK, "activate seq 2 failed: {raw_ok}");
    assert_eq!(j_ok["entitlement"]["envelopeSeq"], 2);

    let seat = crate::seat_header::acquire(addr, "tok_owner").await?;
    let idem_memo = "idem_p26_memo_commit_0001";
    let (st_m1, _, raw_m1, _) = http_call(
        addr,
        Method::POST,
        "/api/v1/metadata/commands/org.direction.create",
        &[
            ("authorization", &auth_owner),
            ("idempotency-key", idem_memo),
            ("X-Seat-Grant", &seat),
        ],
        Some(direction_body.clone()),
    )
    .await?;
    assert_eq!(
        st_m1,
        StatusCode::CREATED,
        "licensed write failed: {raw_m1}"
    );

    // Verify Owner/SuperAdmin calling unentitled slot `conf:construction` gets 402 `slot_not_entitled`!
    let slot_ctx = TenantCtx {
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
    let grant = serde_json::from_str(&seat).map_err(|e| e.to_string())?;
    let slot_err = aifina_store_pg::licensing::seat_lease_repo::with_seat_grant(
        Some(grant),
        state.command_bus.dispatch(
            &slot_ctx,
            CommandEnvelope {
                command_key: "construction.project.create".to_owned(),
                idempotency_key: "idem_p26_slot_const_0001".to_owned(),
                payload: json!({ "name": "Bridge-1" }),
            },
        ),
    )
    .await
    .err()
    .ok_or_else(|| "missing conf:construction must return 402 even for builtin.owner".to_owned())?;
    assert_eq!(slot_err.status, 402);
    assert_eq!(slot_err.code, "axioma.license.slot_not_entitled");

    // 5. Stale seq=1 rejected with 409 aifina.license.stale_envelope_seq!
    let stale_env_1 = build_signed_axlic(
        h.ten_id.as_str(),
        1,
        Some(&iso_from_epoch(now_s + 86_400 * 60)),
        Some("2027-12"),
        &["app:accounting"],
        5,
        "100000",
    )?;
    let (st_stale, _, raw_stale, j_stale) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/entitlements/activate-axlic",
        &[
            ("authorization", &auth_admin),
            ("x-human-actor-proof", "proof_hum_p26"),
            ("idempotency-key", "idem_p26_stale1_0000001"),
        ],
        Some(json!({ "envelope": stale_env_1 })),
    )
    .await?;
    assert_eq!(
        st_stale,
        StatusCode::CONFLICT,
        "stale seq 1 must be 409: {raw_stale}"
    );
    assert_eq!(j_stale["code"], "aifina.license.stale_envelope_seq");

    // 6. Activate expired seq=3 (beyond grace_days=14) -> commercial writes fail 402,
    //    exports stay 200 OK, AND Barrier 6 (retry of committed `idem_memo`) STILL replays 201!
    let expired_env_3 = build_signed_axlic(
        h.ten_id.as_str(),
        3,
        Some(&iso_from_epoch(now_s - 86_400 * 30)),
        None,
        &["app:accounting"],
        5,
        "100000",
    )?;
    let (st_exp_act, _, raw_exp_act, _) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/entitlements/activate-axlic",
        &[
            ("authorization", &auth_admin),
            ("x-human-actor-proof", "proof_hum_p26"),
            ("idempotency-key", "idem_p26_act_exp3_00001"),
        ],
        Some(json!({ "envelope": expired_env_3 })),
    )
    .await?;
    assert_eq!(
        st_exp_act,
        StatusCode::OK,
        "activate expired seq 3 failed: {raw_exp_act}"
    );

    // Retry of already-committed write BEFORE Barrier 7 -> replayed!
    let (st_replay, hdr_replay, raw_replay, _) = http_call(
        addr,
        Method::POST,
        "/api/v1/metadata/commands/org.direction.create",
        &[
            ("authorization", &auth_owner),
            ("idempotency-key", idem_memo),
        ],
        Some(direction_body.clone()),
    )
    .await?;
    assert_eq!(
        st_replay,
        StatusCode::CREATED,
        "Barrier 6 replay failed under expired license: {raw_replay}"
    );
    assert_eq!(
        hdr_replay
            .get("x-idempotency-replayed")
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );

    // Fresh mutation under expired license -> 402!
    let (st_new_exp, _, _, j_new_exp) = http_call(
        addr,
        Method::POST,
        "/api/v1/metadata/commands/org.direction.create",
        &[
            ("authorization", &auth_owner),
            ("idempotency-key", "idem_p26_fresh_exp_0001"),
        ],
        Some(direction_body),
    )
    .await?;
    assert_eq!(st_new_exp, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(j_new_exp["code"], "axioma.license.read_only_grace_expired");

    // /readyz fails closed if readiness toggled false.
    state.ready.store(false, Ordering::Release);
    let (st_not_ready, _, _, _) = http_call(addr, Method::GET, "/readyz", &[], None).await?;
    assert_eq!(st_not_ready, StatusCode::SERVICE_UNAVAILABLE);
    Ok(())
}
