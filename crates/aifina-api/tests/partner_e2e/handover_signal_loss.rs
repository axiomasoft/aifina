//! Live two-replica PG 19 + Axum 0.8 + WebSocket E2E test for Z99 / I40b:
//! - Pauses `LISTEN aifina_partner_invalidation` signal delivery on Replica A while Replica B
//!   commits a client handover for Org O (firm C).
//! - Verifies Replica A closes Org O's active partner WebSocket with `4001` within the signal-loss
//!   deadline, rejects stale HTTP reads (`403`), rejects direct `CommandBus` writes, and suspends
//!   background `run_as` jobs (`SuspendedAuthz`).
//! - Confirms firm C's separate access to neighbor Org B remains `200 OK` before and after
//!   restoring signal delivery on Replica A.

use std::time::{Duration, Instant};

use aifina_api::partner_runtime::revalidate_background_step_live_cp;
use aifina_authz::{AbacContext, BackgroundJobStatus, BackgroundRunAsStep};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use aifina_ports::CommandEnvelope;
use futures_util::StreamExt;
use hyper::{Method, StatusCode};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::{
    PgPartnerCluster, fmt_us_as_ms, http_req, issue_assertion_header, make_ulid, mint_ws_ticket,
    now_secs, open_ws_with_ticket, register_actor_session,
};

#[tokio::test]
async fn handover_closes_old_sessions_under_paused_signal_while_preserving_neighbor()
-> Result<(), String> {
    let cluster = PgPartnerCluster::start("handover_sigloss").await?;
    let (rep_a, addr_a, cancel_a) = cluster.boot_production_replica().await?;
    let (rep_b, addr_b, cancel_b) = cluster.boot_production_replica().await?;

    let firm_c = make_ulid("prt", 80);
    let firm_c_owner = make_ulid("usr", 80);
    let staff_s = make_ulid("pst", 81);
    let staff_s_ident = make_ulid("usr", 81);
    let owner_o = make_ulid("usr", 82);
    let owner_b = make_ulid("usr", 83);
    let tenant_o = make_ulid("ten", 82);
    let tenant_b = make_ulid("ten", 83);
    let org_o = make_ulid("org", 82);
    let org_b = make_ulid("org", 83);
    let grant_o = make_ulid("grt", 82);
    let grant_b = make_ulid("grt", 83);

    cluster
        .seed_org_on_pod("pod_01", &tenant_o, &org_o, &owner_o, true)
        .await?;
    cluster
        .seed_org_on_pod("pod_01", &tenant_b, &org_b, &owner_b, true)
        .await?;
    cluster
        .activate_direct_license(&rep_a, &tenant_o, &tenant_o, &org_o, &owner_o)
        .await?;
    cluster
        .seed_handover_tariffler_snapshot(&org_o, &tenant_o)
        .await?;

    cluster
        .seed_partner_firm(&firm_c, &firm_c_owner, "firm-c-sigloss", "Outsourcer C")
        .await?;
    cluster
        .seed_partner_staff(&staff_s, &firm_c, &staff_s_ident, "LEAD_ACCOUNTANT")
        .await?;
    cluster
        .seed_client_grant(
            &grant_o,
            &firm_c,
            &tenant_o,
            &org_o,
            Some("550e8400-e29b-41d4-a716-446655440082"),
        )
        .await?;
    cluster
        .seed_client_grant(
            &grant_b,
            &firm_c,
            &tenant_b,
            &org_b,
            Some("550e8400-e29b-41d4-a716-446655440083"),
        )
        .await?;
    cluster
        .seed_pool_assignment(
            &make_ulid("pas", 82),
            &firm_c,
            &staff_s,
            &org_o,
            "LEAD_ACCOUNTANT",
        )
        .await?;
    cluster
        .seed_pool_assignment(
            &make_ulid("pas", 83),
            &firm_c,
            &staff_s,
            &org_b,
            "LEAD_ACCOUNTANT",
        )
        .await?;

    for (rep, tok_owner_o, tok_staff) in [
        (&rep_a, "tok_owner_o_a", "tok_staff_s_a"),
        (&rep_b, "tok_owner_o_b", "tok_staff_s_b"),
    ] {
        register_actor_session(
            rep,
            tok_owner_o,
            &tenant_o,
            &org_o,
            &owner_o,
            &make_ulid("ses", 82),
            "builtin.owner",
            true,
            Some("hp_owner_o"),
        )?;
        register_actor_session(
            rep,
            tok_staff,
            &tenant_o,
            &org_o,
            &staff_s_ident,
            &make_ulid("ses", 81),
            "builtin.chief_accountant",
            true,
            Some("hp_staff_s"),
        )?;
    }

    register_actor_session(
        &rep_a,
        "tok_staff_s_org_b",
        &tenant_b,
        &org_b,
        &staff_s_ident,
        &make_ulid("ses", 83),
        "builtin.chief_accountant",
        true,
        Some("hp_staff_s"),
    )?;

    // Mint assertions for Org O and neighbor Org B on Replica A + open WS stream for Org O.
    let (hdr_o, ticket_o, _, _) = mint_ws_ticket(
        addr_a,
        "tok_staff_s_a",
        &firm_c,
        &org_o,
        "LEAD_ACCOUNTANT",
        45,
    )
    .await?;
    let (st_b_iss, hdr_b, _) = issue_assertion_header(
        addr_a,
        "tok_staff_s_org_b",
        &firm_c,
        &org_b,
        "LEAD_ACCOUNTANT",
        45,
    )
    .await?;
    assert_eq!(st_b_iss, StatusCode::OK);
    let mut ws_o = open_ws_with_ticket(addr_a, &ticket_o)
        .await
        .map_err(|e| format!("ws_o connect: {e}"))?;

    // Warm Replica A partner epoch cache for both Org O and Org B.
    let (st_warm_o, _) = http_req(
        addr_a,
        Method::GET,
        "/api/v1/org/current",
        "tok_staff_s_a",
        &[("X-Partner-Assertion", &hdr_o)],
        None,
    )
    .await?;
    assert_eq!(st_warm_o, StatusCode::OK);
    let (st_warm_b, _) = http_req(
        addr_a,
        Method::GET,
        "/api/v1/org/current",
        "tok_staff_s_org_b",
        &[("X-Partner-Assertion", &hdr_b)],
        None,
    )
    .await?;
    assert_eq!(st_warm_b, StatusCode::OK);

    // Pause PG invalidation signal delivery on Replica A (simulating lost notify/sleep).
    rep_a.set_partner_signal_delivery_paused(true);

    // Commit handover of Org O on Replica B!
    let seat_b = crate::seat_header::acquire(addr_b, "tok_owner_o_b").await?;
    let t_handover = Instant::now();
    let (st_ho, val_ho) = http_req(
        addr_b,
        Method::POST,
        &format!("/api/v1/partner/clients/{org_o}/handover"),
        "tok_owner_o_b",
        &[
            ("X-Seat-Grant", &seat_b),
            ("Idempotency-Key", "handover_sigloss_z99_001"),
            ("X-Human-Actor-Proof", "hp_owner_o"),
        ],
        Some(json!({
            "confirmedByOwner": true,
            "intent": "TERMINATE_PARTNER_HANDOVER",
            "expectedPartnerFirmId": firm_c,
            "expectedGrantId": grant_o,
            "expectedEngagementEpoch": 1
        })),
    )
    .await?;
    assert_eq!(
        st_ho,
        StatusCode::OK,
        "handover on replica B failed: {val_ho}"
    );
    assert_eq!(val_ho["newEngagementEpoch"], 2);

    // Replica A MUST close Org O's active WS with 4001 within the signal-loss deadline!
    let mut saw_4001 = false;
    while let Ok(Some(Ok(msg))) =
        tokio::time::timeout(Duration::from_millis(900), ws_o.next()).await
    {
        if let WsMessage::Close(Some(cf)) = msg
            && u16::from(cf.code) == 4001
        {
            saw_4001 = true;
            break;
        }
    }
    let close_us = t_handover.elapsed().as_micros();
    assert!(
        saw_4001,
        "signal-paused replica A MUST close Org O WS with 4001 after handover"
    );
    assert!(
        close_us < 850_000,
        "handover signal-loss WS close took {} ms",
        fmt_us_as_ms(close_us)
    );

    // Old partner HTTP read of Org O on signal-paused Replica A -> 403!
    let (st_o_after, val_o_after) = http_req(
        addr_a,
        Method::GET,
        "/api/v1/org/current",
        "tok_staff_s_a",
        &[("X-Partner-Assertion", &hdr_o)],
        None,
    )
    .await?;
    assert_eq!(
        st_o_after,
        StatusCode::FORBIDDEN,
        "stale Org O HTTP read must be 403 under signal loss: {val_o_after}"
    );

    // Separate access of firm C staff S to neighbor Org B -> STILL 200 OK!
    let (st_b_after, val_b_after) = http_req(
        addr_a,
        Method::GET,
        "/api/v1/org/current",
        "tok_staff_s_org_b",
        &[("X-Partner-Assertion", &hdr_b)],
        None,
    )
    .await?;
    assert_eq!(
        st_b_after,
        StatusCode::OK,
        "neighbor Org B access must remain 200 OK: {val_b_after}"
    );

    // Direct CommandBus write by old partner staff on Org O -> Err (0 effects)!
    let revoked_ctx = TenantCtx {
        tenant_id: TenantId::parse(&tenant_o).map_err(|e| e.to_string())?,
        org_id: OrgId::parse(&org_o).map_err(|e| e.to_string())?,
        actor_id: ActorId::parse(&staff_s_ident).map_err(|e| e.to_string())?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse(&make_ulid("ses", 81)).map_err(|e| e.to_string())?,
        active_role_id: "builtin.chief_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let cmd_err = rep_a
        .command_bus
        .dispatch(
            &revoked_ctx,
            CommandEnvelope {
                command_key: "org.direction.create".to_owned(),
                idempotency_key: "sigloss_revoked_cmd_01".to_owned(),
                payload: json!({
                    "id": make_ulid("dir", 82),
                    "name": "Should be blocked post handover"
                }),
            },
        )
        .await;
    assert!(
        cmd_err.is_err(),
        "direct CommandBus write MUST reject old partner staff after handover"
    );

    // Background `run_as` revalidation against live CP -> SuspendedAuthz!
    let bg_status = revalidate_background_step_live_cp(
        &rep_a.authz,
        &cluster.cp_pool,
        &revoked_ctx,
        &BackgroundRunAsStep {
            job_id: "job_sigloss_z99".to_owned(),
            ability_key: "ledger.entry.post".to_owned(),
            abac: AbacContext::default(),
            queued_staff_epoch: 1,
            queued_placement_epoch: 1,
        },
        1,
        now_secs(),
    )
    .await;
    assert_eq!(bg_status, BackgroundJobStatus::SuspendedAuthz);

    // Restore signal delivery on Replica A -> Org O stays 403, Org B stays 200 OK.
    rep_a.set_partner_signal_delivery_paused(false);
    let (st_o_restored, _) = http_req(
        addr_a,
        Method::GET,
        "/api/v1/org/current",
        "tok_staff_s_a",
        &[("X-Partner-Assertion", &hdr_o)],
        None,
    )
    .await?;
    assert_eq!(st_o_restored, StatusCode::FORBIDDEN);
    let (st_b_restored, _) = http_req(
        addr_a,
        Method::GET,
        "/api/v1/org/current",
        "tok_staff_s_org_b",
        &[("X-Partner-Assertion", &hdr_b)],
        None,
    )
    .await?;
    assert_eq!(st_b_restored, StatusCode::OK);

    println!(
        "[I40b Z99 METRIC] handover_signal_loss_close_ms={} org_o_status=403 org_b_status=200 bg_status=SuspendedAuthz",
        fmt_us_as_ms(close_us)
    );

    cancel_a.cancel();
    cancel_b.cancel();
    Ok(())
}
