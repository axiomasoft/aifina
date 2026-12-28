//! §4.3, §4.4 & §4.6 Handover authorization boundaries, crash/resume after CP `COMMIT`
//! (proving immediate old-mandate rejection & `409` on stale in-flight tokens/grants BEFORE
//! pod/KEK/license steps complete), idempotent resume, single epoch bump, and data preservation.

#[path = "handover_crash_resume_and_409/handover_state.rs"]
mod handover_state;

use std::time::Duration;

use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use aifina_partners::client_handover::{HandoverRequest, PartnerHandoverRepository as _};
use aifina_ports::CommandEnvelope;
use aifina_store_pg::PgPartnerHandoverRepository;
use futures_util::StreamExt;
use hyper::{Method, StatusCode};
use serde_json::json;
use sqlx::Row;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::{
    PgPartnerCluster, http_req, issue_assertion_header, make_ulid, now_secs, open_ws_with_ticket,
    register_actor_session,
};

#[tokio::test]
async fn handover_resumes_after_crash_and_rejects_stale_in_flight_tokens() -> Result<(), String> {
    let cluster = PgPartnerCluster::start("handover409").await?;
    let (rep_a, addr_a, cancel_a) = cluster.boot_production_replica().await?;

    let firm_1 = make_ulid("prt", 70);
    let firm_owner = make_ulid("usr", 70);
    let staff_id = make_ulid("pst", 71);
    let staff_ident = make_ulid("usr", 71);
    let owner_a = make_ulid("usr", 72);
    let owner_b = make_ulid("usr", 73);
    let tenant_a = make_ulid("ten", 72);
    let tenant_b = make_ulid("ten", 73);
    let org_a = make_ulid("org", 72);
    let org_b = make_ulid("org", 73);
    let grant_a = make_ulid("grt", 72);
    let tok_confirm_id = make_ulid("pct", 72);
    let agt_grant_id = make_ulid("agp", 72);

    // Org A has verified EIO; Org B has NO verified EIO!
    cluster
        .seed_org_on_pod("pod_01", &tenant_a, &org_a, &owner_a, true)
        .await?;
    cluster
        .seed_org_on_pod("pod_01", &tenant_b, &org_b, &owner_b, false)
        .await?;
    cluster
        .activate_direct_license(&rep_a, &tenant_a, &tenant_a, &org_a, &owner_a)
        .await?;
    cluster
        .seed_handover_tariffler_snapshot(&org_a, &tenant_a)
        .await?;

    cluster
        .seed_partner_firm(&firm_1, &firm_owner, "outsourcer-one", "Outsourcer One")
        .await?;
    cluster
        .seed_partner_staff(&staff_id, &firm_1, &staff_ident, "LEAD_ACCOUNTANT")
        .await?;
    cluster
        .seed_client_grant(
            &grant_a,
            &firm_1,
            &tenant_a,
            &org_a,
            Some("550e8400-e29b-41d4-a716-446655440072"),
        )
        .await?;
    cluster
        .seed_pool_assignment(
            &make_ulid("pas", 72),
            &firm_1,
            &staff_id,
            &org_a,
            "LEAD_ACCOUNTANT",
        )
        .await?;

    // Seed existing client primary doc + active pod confirmation token + active autonomy grant (epoch 1).
    let doc_id = make_ulid("doc", 72);
    cluster
        .seed_handover_pod_fixtures(
            &tenant_a,
            &org_a,
            &doc_id,
            &tok_confirm_id,
            &agt_grant_id,
            &staff_ident,
            &grant_a,
        )
        .await?;

    register_actor_session(
        &rep_a,
        "tok_owner_a",
        &tenant_a,
        &org_a,
        &owner_a,
        &make_ulid("ses", 72),
        "builtin.owner",
        true,
        Some("hp_owner_a"),
    )?;
    register_actor_session(
        &rep_a,
        "tok_owner_b",
        &tenant_b,
        &org_b,
        &owner_b,
        &make_ulid("ses", 73),
        "builtin.owner",
        true,
        Some("hp_owner_b"),
    )?;
    register_actor_session(
        &rep_a,
        "tok_staff_a",
        &tenant_a,
        &org_a,
        &staff_ident,
        &make_ulid("ses", 71),
        "builtin.chief_accountant",
        true,
        Some("hp_staff_a"),
    )?;

    // 1. Authz boundaries:
    // (a) Cross-tenant Owner A trying to hand over Org B -> 403!
    let (st_xten, _) = http_req(
        addr_a,
        Method::POST,
        &format!("/api/v1/partner/clients/{org_b}/handover"),
        "tok_owner_a",
        &[("X-Human-Actor-Proof", "hp_owner_a")],
        Some(json!({ "isVerifiedEio": true })),
    )
    .await?;
    assert_eq!(
        st_xten,
        StatusCode::FORBIDDEN,
        "cross-tenant handover must be 403"
    );

    // (b) Unverified EIO Owner B spoofing `{"isVerifiedEio": true}` -> 403!
    let (st_spoof, _) = http_req(
        addr_a,
        Method::POST,
        &format!("/api/v1/partner/clients/{org_b}/handover"),
        "tok_owner_b",
        &[("X-Human-Actor-Proof", "hp_owner_b")],
        Some(json!({ "isVerifiedEio": true })),
    )
    .await?;
    assert_eq!(
        st_spoof,
        StatusCode::FORBIDDEN,
        "spoofed EIO handover must be 403"
    );

    // (c) Partner staff attempting handover on Org A -> 403!
    let (st_iss, staff_hdr, _) = issue_assertion_header(
        addr_a,
        "tok_staff_a",
        &firm_1,
        &org_a,
        "LEAD_ACCOUNTANT",
        45,
    )
    .await?;
    assert_eq!(st_iss, StatusCode::OK);
    let (st_pstaff, _) = http_req(
        addr_a,
        Method::POST,
        &format!("/api/v1/partner/clients/{org_a}/handover"),
        "tok_staff_a",
        &[
            ("X-Partner-Assertion", &staff_hdr),
            ("X-Human-Actor-Proof", "hp_staff_a"),
        ],
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        st_pstaff,
        StatusCode::FORBIDDEN,
        "partner staff handover must be 403"
    );

    // Warm partner staff cache & open active WS BEFORE handover crash #1!
    let (st_pre, _) = http_req(
        addr_a,
        Method::GET,
        "/api/v1/org/current",
        "tok_staff_a",
        &[("X-Partner-Assertion", &staff_hdr)],
        None,
    )
    .await?;
    assert_eq!(st_pre, StatusCode::OK);
    let (st_tkt, val_tkt) = http_req(
        addr_a,
        Method::POST,
        "/api/v1/personas/ws-ticket",
        "tok_staff_a",
        &[("X-Partner-Assertion", &staff_hdr)],
        None,
    )
    .await?;
    assert_eq!(st_tkt, StatusCode::CREATED);
    let ws_ticket = val_tkt["data"]["ticket"].as_str().ok_or("missing ticket")?;
    let mut ws_staff = open_ws_with_ticket(addr_a, ws_ticket)
        .await
        .map_err(|e| format!("ws_staff: {e}"))?;

    // 2. CRASH #1 right AFTER CP `COMMIT` (BEFORE pod cutover / KEK / license steps)!
    let handover_repo = PgPartnerHandoverRepository::new(
        cluster.cp_pool.clone(),
        rep_a.placement_router.clone().ok_or("missing router")?,
    );
    let idemp_key = "handover_crash_resume_001";
    let step1_rec = handover_repo
        .initiate_cp_handover(&HandoverRequest {
            org_id: org_a.clone(),
            actor_id: owner_a.clone(),
            is_verified_eio: true,
            is_owner_or_ceo: true,
            idempotency_key: idemp_key.to_owned(),
            now_secs: now_secs(),
        })
        .await
        .map_err(|e| format!("step1 CP commit: {e}"))?;
    assert_eq!(step1_rec.new_engagement_epoch, 2);

    // Immediately verify old partner WS closes `4001` & cached assertion fails `403` BEFORE pod steps run!
    let mut closed_4001 = false;
    while let Ok(Some(Ok(msg))) =
        tokio::time::timeout(Duration::from_millis(900), ws_staff.next()).await
    {
        if let WsMessage::Close(Some(cf)) = msg
            && u16::from(cf.code) == 4001
        {
            closed_4001 = true;
            break;
        }
    }
    assert!(
        closed_4001,
        "partner WS MUST close 4001 immediately after handover CP COMMIT"
    );

    let (st_post_cp, val_post_cp) = http_req(
        addr_a,
        Method::GET,
        "/api/v1/org/current",
        "tok_staff_a",
        &[("X-Partner-Assertion", &staff_hdr)],
        None,
    )
    .await?;
    assert_eq!(
        st_post_cp,
        StatusCode::FORBIDDEN,
        "cached assertion after CP commit: {val_post_cp}"
    );

    // In-flight TX2 with old confirmation token & old autonomy grant MUST return 409 BEFORE pod cutover!
    let internal_acct_a = make_ulid("usr", 74);
    let internal_ses_a = make_ulid("ses", 74);
    register_actor_session(
        &rep_a,
        "tok_acct_a",
        &tenant_a,
        &org_a,
        &internal_acct_a,
        &internal_ses_a,
        "builtin.chief_accountant",
        true,
        None,
    )?;
    let owner_ctx = TenantCtx {
        tenant_id: TenantId::parse(&tenant_a).map_err(|e| e.to_string())?,
        org_id: OrgId::parse(&org_a).map_err(|e| e.to_string())?,
        actor_id: ActorId::parse(&internal_acct_a).map_err(|e| e.to_string())?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse(&internal_ses_a).map_err(|e| e.to_string())?,
        active_role_id: "builtin.chief_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let grant = crate::seat::acquire(rep_a.command_bus.as_ref(), &owner_ctx)
        .await
        .map_err(|e| e.to_string())?;
    let Err(err_tok) = aifina_store_pg::licensing::seat_lease_repo::with_seat_grant(
        Some(grant),
        rep_a.command_bus.dispatch(
            &owner_ctx,
            CommandEnvelope {
                command_key: "ledger.post_manual_memo".to_owned(),
                idempotency_key: "inflight_tok_409_pre_pod".to_owned(),
                payload: json!({ "bookCode": "RSBU", "confirmationTokenId": tok_confirm_id }),
            },
        ),
    )
    .await
    else {
        return Err(
            "stale confirmationTokenId MUST return 409 immediately post CP commit".to_owned(),
        );
    };
    assert_eq!(err_tok.status, 409, "expected 409: {err_tok:?}");

    let grant = crate::seat::acquire(rep_a.command_bus.as_ref(), &owner_ctx)
        .await
        .map_err(|e| e.to_string())?;
    let Err(err_agt) = aifina_store_pg::licensing::seat_lease_repo::with_seat_grant(
        Some(grant),
        rep_a.command_bus.dispatch(
            &owner_ctx,
            CommandEnvelope {
                command_key: "ledger.post_manual_memo".to_owned(),
                idempotency_key: "inflight_agt_409_pre_pod".to_owned(),
                payload: json!({ "bookCode": "RSBU", "autonomyGrantId": agt_grant_id }),
            },
        ),
    )
    .await
    else {
        return Err("stale autonomyGrantId MUST return 409 immediately post CP commit".to_owned());
    };
    assert_eq!(err_agt.status, 409, "expected 409: {err_agt:?}");

    // 3. CRASH #2 after pod cutover + KEK rewrap BEFORE license/complete -> RESUME via live HTTP + replay!
    handover_repo
        .execute_pod_cutover(&step1_rec)
        .await
        .map_err(|e| e.to_string())?;
    handover_repo
        .rewrap_org_kek(&step1_rec)
        .await
        .map_err(|e| e.to_string())?;

    let seat = crate::seat_header::acquire(addr_a, "tok_owner_a").await?;
    let (st_resume, val_resume) = http_req(
        addr_a,
        Method::POST,
        &format!("/api/v1/partner/clients/{org_a}/handover"),
        "tok_owner_a",
        &[
            ("X-Seat-Grant", &seat),
            ("Idempotency-Key", idemp_key),
            ("X-Human-Actor-Proof", "hp_owner_a"),
        ],
        Some(json!({ "confirmedByOwner": true, "intent": "TERMINATE_PARTNER_HANDOVER" })),
    )
    .await?;
    assert_eq!(
        st_resume,
        StatusCode::OK,
        "handover resume failed: {val_resume}"
    );
    assert_eq!(val_resume["newEngagementEpoch"], 2);
    assert_eq!(val_resume["directAxlicMode"], "GRACE_FULL");
    assert_eq!(val_resume["mchdTaskStatus"], "MCHD_REVOKE_PENDING");
    assert_eq!(val_resume["status"], "COMPLETED");
    let first_axlic_id = val_resume["directAxlicId"]
        .as_str()
        .ok_or("missing directAxlicId")?
        .to_owned();

    // Idempotent replay with same Idempotency-Key MUST NOT bump epoch again or issue a second license!
    let (st_replay, val_replay) = http_req(
        addr_a,
        Method::POST,
        &format!("/api/v1/partner/clients/{org_a}/handover"),
        "tok_owner_a",
        &[
            ("X-Seat-Grant", &seat),
            ("Idempotency-Key", idemp_key),
            ("X-Human-Actor-Proof", "hp_owner_a"),
        ],
        Some(json!({ "confirmedByOwner": true, "intent": "TERMINATE_PARTNER_HANDOVER" })),
    )
    .await?;
    assert_eq!(
        st_replay,
        StatusCode::OK,
        "handover replay failed: {val_replay}"
    );
    assert_eq!(val_replay["newEngagementEpoch"], 2);
    assert_eq!(val_replay["directAxlicId"], first_axlic_id);

    handover_state::assert_completed_handover(
        &cluster,
        &grant_a,
        &org_a,
        &tok_confirm_id,
        &agt_grant_id,
        &doc_id,
    )
    .await?;

    // Post-handover TX2 with invalidated token STILL returns 409!
    let grant = crate::seat::acquire(rep_a.command_bus.as_ref(), &owner_ctx)
        .await
        .map_err(|e| e.to_string())?;
    let Err(err_tok_post) = aifina_store_pg::licensing::seat_lease_repo::with_seat_grant(
        Some(grant),
        rep_a.command_bus.dispatch(
            &owner_ctx,
            CommandEnvelope {
                command_key: "ledger.post_manual_memo".to_owned(),
                idempotency_key: "inflight_tok_409_post_pod".to_owned(),
                payload: json!({ "bookCode": "RSBU", "confirmationTokenId": tok_confirm_id }),
            },
        ),
    )
    .await
    else {
        return Err("invalidated token MUST still return 409 after handover".to_owned());
    };
    assert_eq!(err_tok_post.status, 409);

    cancel_a.cancel();
    Ok(())
}
