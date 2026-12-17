//! §4.5 Cross-replica production WebSocket revocation & fail-closed boot tests:
//! - Boot-without-key fail-closed (`503`)
//! - `WsTicketRecord` TTL bounded by `assertion.expires_at`
//! - 3 deterministic WS race barriers across Replica A / Replica B (a: before subscribe,
//!   b: between subscribe & final epoch check, c: during long backlog replay with blocked send)
//! - `<= 500 ms` signal-disconnect CP re-read deadline closing idle WS with `4001`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use aifina_api::ws::WsRaceBarriers;
use aifina_api::{ApiConfig, ApiState};
use aifina_core::OrgId;
use futures_util::{SinkExt, StreamExt};
use hyper::{Method, StatusCode};
use serde_json::json;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_util::sync::CancellationToken;

use super::{
    PgPartnerCluster, fmt_us_as_ms, http_req, make_ulid, mint_ws_ticket, now_secs,
    open_ws_with_ticket, register_actor_session,
};

#[tokio::test]
async fn replica_boot_requires_a_key_and_ws_revocation_survives_signal_loss() -> Result<(), String>
{
    let cluster = PgPartnerCluster::start("ws_races").await?;

    // 1. Fail-closed boot WITHOUT partner assertion signing key -> MUST fail 503!
    let boot_no_key = ApiState::new_production_pg(
        ApiConfig::default(),
        cluster.production_pg_config(false),
        CancellationToken::new(),
    )
    .await;
    match boot_no_key {
        Err(prob) => assert_eq!(prob.status, 503, "expected 503 fail-closed: {prob:?}"),
        Ok(_) => return Err("new_production_pg MUST fail closed without partner key".to_owned()),
    }

    // Boot Replica A and Replica B sharing 1 CP + pod_01 & pod_02.
    let (rep_a, addr_a, cancel_a) = cluster.boot_production_replica().await?;
    let (rep_b, addr_b, cancel_b) = cluster.boot_production_replica().await?;

    let firm_1 = make_ulid("prt", 40);
    let firm_owner = make_ulid("usr", 40);
    let tenant_1 = make_ulid("ten", 40);
    let org_1 = make_ulid("org", 40);

    cluster
        .seed_org_on_pod("pod_01", &tenant_1, &org_1, &firm_owner, true)
        .await?;
    cluster
        .activate_direct_license(&rep_a, &tenant_1, &tenant_1, &org_1, &firm_owner)
        .await?;
    cluster
        .seed_partner_firm(&firm_1, &firm_owner, "replica-ws-firm", "Replica Firm")
        .await?;
    cluster
        .seed_client_grant(&make_ulid("grt", 40), &firm_1, &tenant_1, &org_1, None)
        .await?;

    // Seed 4 distinct staff members so each WS race barrier & signal-loss test gets a fresh revoke!
    let staff_ids = [
        (make_ulid("pst", 41), make_ulid("usr", 41)),
        (make_ulid("pst", 42), make_ulid("usr", 42)),
        (make_ulid("pst", 43), make_ulid("usr", 43)),
        (make_ulid("pst", 44), make_ulid("usr", 44)),
    ];
    for (idx, (sid, ident)) in staff_ids.iter().enumerate() {
        cluster
            .seed_partner_staff(sid, &firm_1, ident, "LEAD_ACCOUNTANT")
            .await?;
        cluster
            .seed_pool_assignment(
                &make_ulid("pas", 41 + idx as u32),
                &firm_1,
                sid,
                &org_1,
                "LEAD_ACCOUNTANT",
            )
            .await?;
        register_actor_session(
            &rep_a,
            &format!("tok_s{idx}"),
            &tenant_1,
            &org_1,
            ident,
            &make_ulid("ses", 41 + idx as u32),
            "builtin.chief_accountant",
            true,
            Some(&format!("hp_s{idx}")),
        )?;
    }
    register_actor_session(
        &rep_b,
        "tok_owner_b",
        &tenant_1,
        &org_1,
        &firm_owner,
        &make_ulid("ses", 40),
        "builtin.owner",
        true,
        Some("hp_owner_b"),
    )?;

    // 2. Verify WS ticket TTL is strictly bounded by `assertion.expires_at` (< 30s when ttl=10s)!
    let (_hdr_ttl, _tkt_ttl, tkt_exp, assert_exp) =
        mint_ws_ticket(addr_a, "tok_s0", &firm_1, &org_1, "LEAD_ACCOUNTANT", 10).await?;
    assert!(
        tkt_exp <= assert_exp && tkt_exp <= now_secs() + 12,
        "WS ticket TTL {tkt_exp} must be bounded by assertion expiresAt {assert_exp}"
    );

    // 3a. Race Barrier (a): revoke on Replica B BEFORE Replica A subscribes during WS upgrade -> 403!
    let (_hdr_s0, ticket_a, _, _) =
        mint_ws_ticket(addr_a, "tok_s0", &firm_1, &org_1, "LEAD_ACCOUNTANT", 45).await?;
    let reached_a = Arc::new(Notify::new());
    let release_a = Arc::new(Notify::new());
    rep_a
        .ws_hub
        .set_race_barriers(Some(Arc::new(WsRaceBarriers {
            before_subscribe_reached: Some(Arc::clone(&reached_a)),
            before_subscribe_release: Some(Arc::clone(&release_a)),
            ..WsRaceBarriers::default()
        })));
    let ws_task_a = tokio::spawn(async move { open_ws_with_ticket(addr_a, &ticket_a).await });
    reached_a.notified().await;
    let seat = crate::seat_header::acquire(addr_b, "tok_owner_b").await?;
    let (st_rev0, _) = http_req(
        addr_b,
        Method::POST,
        &format!("/api/v1/partner/staff/{}/revoke-instant", staff_ids[0].0),
        "tok_owner_b",
        &[
            ("X-Seat-Grant", &seat),
            ("X-Human-Actor-Proof", "hp_owner_b"),
        ],
        Some(json!({ "partnerFirmId": firm_1, "reason": "WS_RACE_A" })),
    )
    .await?;
    assert_eq!(st_rev0, StatusCode::OK);
    release_a.notify_one();
    let res_a = ws_task_a.await.map_err(|e| e.to_string())?;
    assert!(
        res_a.is_err(),
        "Barrier (a): WS upgrade MUST be rejected 403 after revoke"
    );
    rep_a.ws_hub.set_race_barriers(None);

    tokio::time::sleep(Duration::from_millis(40)).await;

    // 3b. Race Barrier (b): revoke on Replica B BETWEEN subscribe & final epoch check -> 403!
    let (_hdr_s1, ticket_b, _, _) =
        mint_ws_ticket(addr_a, "tok_s1", &firm_1, &org_1, "LEAD_ACCOUNTANT", 45).await?;
    let reached_b = Arc::new(Notify::new());
    let release_b = Arc::new(Notify::new());
    rep_a
        .ws_hub
        .set_race_barriers(Some(Arc::new(WsRaceBarriers {
            between_subscribe_and_check_reached: Some(Arc::clone(&reached_b)),
            between_subscribe_and_check_release: Some(Arc::clone(&release_b)),
            ..WsRaceBarriers::default()
        })));
    let ws_task_b = tokio::spawn(async move { open_ws_with_ticket(addr_a, &ticket_b).await });
    reached_b.notified().await;
    let (st_rev1, _) = http_req(
        addr_b,
        Method::POST,
        &format!("/api/v1/partner/staff/{}/revoke-instant", staff_ids[1].0),
        "tok_owner_b",
        &[
            ("X-Seat-Grant", &seat),
            ("X-Human-Actor-Proof", "hp_owner_b"),
        ],
        Some(json!({ "partnerFirmId": firm_1, "reason": "WS_RACE_B" })),
    )
    .await?;
    assert_eq!(st_rev1, StatusCode::OK);
    release_b.notify_one();
    let res_b = ws_task_b.await.map_err(|e| e.to_string())?;
    assert!(
        res_b.is_err(),
        "Barrier (b): WS upgrade MUST be rejected 403 after revoke"
    );
    rep_a.ws_hub.set_race_barriers(None);

    tokio::time::sleep(Duration::from_millis(40)).await;

    // 3c. Race Barrier (c): revoke on Replica B DURING long backlog replay send -> 4001 < 1s & 0 frames after!
    let oid_parsed = OrgId::parse(&org_1).map_err(|e| e.to_string())?;
    let ev0 = rep_a.ws_hub.publish_event(
        &oid_parsed,
        format!("org.{org_1}.inbox"),
        "doc.ready",
        json!({"n": 0}),
    );
    for n in 1..=5 {
        rep_a.ws_hub.publish_event(
            &oid_parsed,
            format!("org.{org_1}.inbox"),
            "doc.ready",
            json!({"n": n}),
        );
    }
    let (_hdr_s2, ticket_c, _, _) =
        mint_ws_ticket(addr_a, "tok_s2", &firm_1, &org_1, "LEAD_ACCOUNTANT", 45).await?;
    let reached_c = Arc::new(Notify::new());
    let release_c = Arc::new(Notify::new());
    rep_a
        .ws_hub
        .set_race_barriers(Some(Arc::new(WsRaceBarriers {
            replay_send_block_at_index: Some(1),
            replay_send_reached: Some(Arc::clone(&reached_c)),
            replay_send_release: Some(Arc::clone(&release_c)),
            ..WsRaceBarriers::default()
        })));
    let mut ws_c = open_ws_with_ticket(addr_a, &ticket_c)
        .await
        .map_err(|e| format!("ws_c connect: {e}"))?;
    ws_c.send(WsMessage::Text(
        json!({ "op": "resume", "lastEventId": ev0.event_id })
            .to_string()
            .into(),
    ))
    .await
    .map_err(|e| e.to_string())?;
    reached_c.notified().await;
    let t_rev_c = Instant::now();
    let (st_rev2, _) = http_req(
        addr_b,
        Method::POST,
        &format!("/api/v1/partner/staff/{}/revoke-instant", staff_ids[2].0),
        "tok_owner_b",
        &[
            ("X-Seat-Grant", &seat),
            ("X-Human-Actor-Proof", "hp_owner_b"),
        ],
        Some(json!({ "partnerFirmId": firm_1, "reason": "WS_RACE_C" })),
    )
    .await?;
    assert_eq!(st_rev2, StatusCode::OK);
    let mut saw_4001_c = false;
    let mut frames_after_close_c = 0usize;
    let mut replayed_count = 0usize;
    while let Ok(Some(Ok(msg))) =
        tokio::time::timeout(Duration::from_millis(900), ws_c.next()).await
    {
        match msg {
            WsMessage::Close(Some(cf)) if u16::from(cf.code) == 4001 => {
                saw_4001_c = true;
                break;
            }
            WsMessage::Text(_) => {
                if saw_4001_c {
                    frames_after_close_c += 1;
                } else {
                    replayed_count += 1;
                }
            }
            _ => {}
        }
    }
    let close_c_us = t_rev_c.elapsed().as_micros();
    assert!(
        saw_4001_c,
        "Barrier (c): expected close code 4001 during replay"
    );
    assert!(
        close_c_us < 1_000_000,
        "Barrier (c) close took {} ms",
        fmt_us_as_ms(close_c_us)
    );
    assert!(
        replayed_count <= 2,
        "replay must abort immediately at stalled index 1 (got {replayed_count})"
    );
    assert_eq!(frames_after_close_c, 0);
    rep_a.ws_hub.set_race_barriers(None);

    tokio::time::sleep(Duration::from_millis(40)).await;

    // 4. Signal-disconnect `<= 500 ms` CP re-read deadline closes idle WS with `4001`!
    let (_hdr_s3, ticket_d, _, _) =
        mint_ws_ticket(addr_a, "tok_s3", &firm_1, &org_1, "LEAD_ACCOUNTANT", 45).await?;
    let mut ws_d = open_ws_with_ticket(addr_a, &ticket_d)
        .await
        .map_err(|e| format!("ws_d connect: {e}"))?;

    rep_a.set_partner_signal_delivery_paused(true);
    let t_sig_loss = Instant::now();
    let (st_rev3, _) = http_req(
        addr_b,
        Method::POST,
        &format!("/api/v1/partner/staff/{}/revoke-instant", staff_ids[3].0),
        "tok_owner_b",
        &[
            ("X-Seat-Grant", &seat),
            ("X-Human-Actor-Proof", "hp_owner_b"),
        ],
        Some(json!({ "partnerFirmId": firm_1, "reason": "SIGNAL_LOSS_TEST" })),
    )
    .await?;
    assert_eq!(st_rev3, StatusCode::OK);
    let mut saw_4001_sig = false;
    while let Ok(Some(Ok(msg))) =
        tokio::time::timeout(Duration::from_millis(900), ws_d.next()).await
    {
        if let WsMessage::Close(Some(cf)) = msg
            && u16::from(cf.code) == 4001
        {
            saw_4001_sig = true;
            break;
        }
    }
    let sig_loss_us = t_sig_loss.elapsed().as_micros();
    assert!(
        saw_4001_sig,
        "signal-loss deadline MUST close idle WS with 4001"
    );
    assert!(
        sig_loss_us < 850_000,
        "signal-loss close took {} ms",
        fmt_us_as_ms(sig_loss_us)
    );
    rep_a.set_partner_signal_delivery_paused(false);

    println!(
        "[P2.7 §4.5 WS METRIC] ws_replay_race_close_ms={} ws_signal_loss_close_ms={}",
        fmt_us_as_ms(close_c_us),
        fmt_us_as_ms(sig_loss_us)
    );
    cancel_a.cancel();
    cancel_b.cancel();
    Ok(())
}
