//! §4.5 Cold restart, direct `CommandBus`, prepared dual-control `REVOKED_BY_STAFF_EPOCH`,
//! background `run_as` (`SuspendedAuthz`), and PG deferred `axioma.authz_valid_until` guard tests.

use aifina_api::partner_runtime::revalidate_background_step_live_cp;
use aifina_authz::{AbacContext, BackgroundJobStatus, BackgroundRunAsStep};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use aifina_ports::CommandEnvelope;
use aifina_store_pg::with_authz_valid_until_ms;
use hyper::{Method, StatusCode};
use serde_json::json;
use sqlx::Row;

use super::{
    PgPartnerCluster, http_req, issue_assertion_header, make_ulid, now_secs, register_actor_session,
};

async fn count_pod_effects(pod_su: &sqlx::PgPool, org_id: &str) -> Result<(i64, i64), String> {
    let outbox: i64 =
        sqlx::query("SELECT COUNT(*)::BIGINT AS c FROM public.sys_outbox WHERE org_id = $1")
            .bind(org_id)
            .fetch_one(pod_su)
            .await
            .map_err(|e| e.to_string())?
            .try_get("c")
            .map_err(|e| e.to_string())?;
    let completed_receipt: i64 = sqlx::query(
        "SELECT COUNT(*)::BIGINT AS c FROM public.cmd_receipt \
         WHERE org_id = $1 AND status = 'COMPLETED'",
    )
    .bind(org_id)
    .fetch_one(pod_su)
    .await
    .map_err(|e| e.to_string())?
    .try_get("c")
    .map_err(|e| e.to_string())?;
    Ok((outbox, completed_receipt))
}

#[tokio::test]
async fn cold_restart_revalidates_direct_commands_dual_control_background_jobs_and_tx2()
-> Result<(), String> {
    let cluster = PgPartnerCluster::start("cold_tx2").await?;
    let (rep_a, addr_a, cancel_a) = cluster.boot_production_replica().await?;
    let (rep_b, addr_b, cancel_b) = cluster.boot_production_replica().await?;

    let firm_1 = make_ulid("prt", 50);
    let firm_owner = make_ulid("usr", 50);
    let staff_id = make_ulid("pst", 51);
    let staff_ident = make_ulid("usr", 51);
    let delegate_ident = make_ulid("usr", 52);
    let tenant_1 = make_ulid("ten", 50);
    let org_1 = make_ulid("org", 50);
    let oid_parsed = OrgId::parse(&org_1).map_err(|e| e.to_string())?;

    cluster
        .seed_org_on_pod("pod_01", &tenant_1, &org_1, &firm_owner, true)
        .await?;
    cluster
        .activate_direct_license(&rep_a, &tenant_1, &tenant_1, &org_1, &firm_owner)
        .await?;
    cluster
        .seed_partner_firm(&firm_1, &firm_owner, "tx2-guard-firm", "TX2 Guard Firm")
        .await?;
    cluster
        .seed_partner_staff(&staff_id, &firm_1, &staff_ident, "LEAD_ACCOUNTANT")
        .await?;
    cluster
        .seed_client_grant(&make_ulid("grt", 50), &firm_1, &tenant_1, &org_1, None)
        .await?;
    cluster
        .seed_pool_assignment(
            &make_ulid("pas", 51),
            &firm_1,
            &staff_id,
            &org_1,
            "LEAD_ACCOUNTANT",
        )
        .await?;

    // Seed transitive CP partner delegation from staff_ident -> delegate_ident.
    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_delegation \
         (id, partner_firm_id, org_id, from_identity_id, to_identity_id, \
          delegator_staff_epoch, delegator_assignment_epoch, delegator_engagement_epoch, expires_at) \
         VALUES ($1, $2, $3, $4, $5, 1, 1, 1, now() + INTERVAL '1 hour')",
    )
    .bind(make_ulid("del", 51))
    .bind(&firm_1)
    .bind(&org_1)
    .bind(&staff_ident)
    .bind(&delegate_ident)
    .execute(&cluster.su_cp)
    .await
    .map_err(|e| e.to_string())?;

    register_actor_session(
        &rep_a,
        "tok_staff_a",
        &tenant_1,
        &org_1,
        &staff_ident,
        &make_ulid("ses", 51),
        "builtin.chief_accountant",
        true,
        Some("hp_staff_a"),
    )?;
    register_actor_session(
        &rep_a,
        "tok_owner_a",
        &tenant_1,
        &org_1,
        &firm_owner,
        &make_ulid("ses", 58),
        "builtin.owner",
        true,
        Some("hp_owner_a"),
    )?;
    register_actor_session(
        &rep_b,
        "tok_owner_b",
        &tenant_1,
        &org_1,
        &firm_owner,
        &make_ulid("ses", 50),
        "builtin.owner",
        true,
        Some("hp_owner_b"),
    )?;

    // Issue a valid signed assertion BEFORE revocation (saved for cold-restart replay).
    let (st_iss, old_assertion_hdr, _) = issue_assertion_header(
        addr_a,
        "tok_staff_a",
        &firm_1,
        &org_1,
        "LEAD_ACCOUNTANT",
        45,
    )
    .await?;
    assert_eq!(st_iss, StatusCode::OK);

    // Stage a pending dual-control approval created by staff_ident BEFORE revocation!
    let apr_id = rep_a
        .authz
        .with_lock(|st| {
            let rec = st.sod.approvals.create_pending(
                oid_parsed.clone(),
                "bank_payment",
                "res_pay_p27",
                "bank.payment.sign_send",
                "digest_p27_dual",
                &staff_ident,
                1,
                &firm_owner,
                None,
                now_secs(),
                Some("pre-revoke dual control".to_owned()),
            )?;
            Ok(rec.approval_id)
        })
        .map_err(|e| e.detail)?;

    // Revoke staff_id on Replica B!
    let seat = crate::seat_header::acquire(addr_b, "tok_owner_b").await?;
    let (st_rev, val_rev) = http_req(
        addr_b,
        Method::POST,
        &format!("/api/v1/partner/staff/{staff_id}/revoke-instant"),
        "tok_owner_b",
        &[
            ("X-Seat-Grant", &seat),
            ("X-Human-Actor-Proof", "hp_owner_b"),
        ],
        Some(json!({ "partnerFirmId": firm_1, "reason": "COLD_AND_TX2_TEST" })),
    )
    .await?;
    assert_eq!(st_rev, StatusCode::OK, "revoke failed: {val_rev}");

    // 1. Cold Restart (fresh Replica C with empty local cache): replay old assertion & transitive delegation -> 403!
    let (rep_c, addr_c, cancel_c) = cluster.boot_production_replica().await?;
    register_actor_session(
        &rep_c,
        "tok_cold_staff",
        &tenant_1,
        &org_1,
        &staff_ident,
        &make_ulid("ses", 60),
        "builtin.chief_accountant",
        true,
        None,
    )?;
    register_actor_session(
        &rep_c,
        "tok_cold_del",
        &tenant_1,
        &org_1,
        &delegate_ident,
        &make_ulid("ses", 61),
        "builtin.accountant",
        false,
        None,
    )?;
    let (st_cold_a, val_cold_a) = http_req(
        addr_c,
        Method::GET,
        "/api/v1/org/current",
        "tok_cold_staff",
        &[("X-Partner-Assertion", &old_assertion_hdr)],
        None,
    )
    .await?;
    assert_eq!(
        st_cold_a,
        StatusCode::FORBIDDEN,
        "cold assertion: {val_cold_a}"
    );
    assert_eq!(val_cold_a["code"], "axioma.auth.partner_staff_revoked");

    let (st_cold_d, val_cold_d) = http_req(
        addr_c,
        Method::GET,
        "/api/v1/org/current",
        "tok_cold_del",
        &[],
        None,
    )
    .await?;
    assert_eq!(
        st_cold_d,
        StatusCode::FORBIDDEN,
        "cold delegate: {val_cold_d}"
    );
    assert_eq!(val_cold_d["code"], "axioma.auth.partner_staff_revoked");

    // 2. Direct `CommandBus::dispatch`, dual-control `REVOKED_BY_STAFF_EPOCH`, background `run_as`, and PG `authz_valid_until`!
    let (out_before, rec_before) = count_pod_effects(&cluster.su_pod1, &org_1).await?;

    let revoked_ctx = TenantCtx {
        tenant_id: TenantId::parse(&tenant_1).map_err(|e| e.to_string())?,
        org_id: oid_parsed.clone(),
        actor_id: ActorId::parse(&staff_ident).map_err(|e| e.to_string())?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse(&make_ulid("ses", 51)).map_err(|e| e.to_string())?,
        active_role_id: "builtin.chief_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let direct_err = rep_a
        .command_bus
        .dispatch(
            &revoked_ctx,
            CommandEnvelope {
                command_key: "org.direction.create".to_owned(),
                idempotency_key: "direct_revoked_cmd_01".to_owned(),
                payload: json!({"id":"dir_01J00000000000000000000524","name":"Partner authorization check"}),
            },
        )
        .await;
    assert!(
        direct_err.is_err(),
        "direct CommandBus MUST reject revoked partner staff"
    );

    // Prepared dual-control approval decide -> REVOKED_BY_STAFF_EPOCH!
    let (st_apr, val_apr) = http_req(
        addr_a,
        Method::POST,
        &format!("/api/v1/personas/approvals/{apr_id}/decide"),
        "tok_owner_a",
        &[
            ("Idempotency-Key", "idem_apr_rev_0001"),
            ("X-Human-Actor-Proof", "hp_owner_a"),
        ],
        Some(json!({
            "decision": "approve",
            "operationDigest": "digest_p27_dual",
        })),
    )
    .await?;
    assert_eq!(st_apr, StatusCode::FORBIDDEN, "approval decide: {val_apr}");
    assert!(
        val_apr.to_string().contains("REVOKED_BY_STAFF_EPOCH"),
        "expected REVOKED_BY_STAFF_EPOCH in {val_apr}"
    );

    // Background `run_as` revalidation against live CP -> SuspendedAuthz!
    let bg_status = revalidate_background_step_live_cp(
        &rep_a.authz,
        &cluster.cp_pool,
        &revoked_ctx,
        &BackgroundRunAsStep {
            job_id: "job_p27_bg".to_owned(),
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

    // Deferred PG constraint trigger `axioma.authz_valid_until` -> rolls back expired TX2 with 0 effects!
    let internal_acct = make_ulid("usr", 59);
    let internal_ses = make_ulid("ses", 59);
    register_actor_session(
        &rep_a,
        "tok_internal_acct",
        &tenant_1,
        &org_1,
        &internal_acct,
        &internal_ses,
        "builtin.chief_accountant",
        true,
        None,
    )?;
    let acct_ctx = TenantCtx {
        tenant_id: TenantId::parse(&tenant_1).map_err(|e| e.to_string())?,
        org_id: oid_parsed,
        actor_id: ActorId::parse(&internal_acct).map_err(|e| e.to_string())?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse(&internal_ses).map_err(|e| e.to_string())?,
        active_role_id: "builtin.chief_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let grant = crate::seat::acquire(rep_a.command_bus.as_ref(), &acct_ctx)
        .await
        .map_err(|e| e.to_string())?;
    let expired_tx_res = aifina_store_pg::licensing::seat_lease_repo::with_seat_grant(Some(grant), with_authz_valid_until_ms(
        Some(1_000), // expired epoch ms (1970)
        rep_a.command_bus.dispatch(
            &acct_ctx,
            CommandEnvelope {
                command_key: "org.direction.create".to_owned(),
                idempotency_key: "expired_valid_until_tx2_01".to_owned(),
                payload: json!({"id":"dir_01J00000000000000000000524","name":"Partner authorization check"}),
            },
        ),
    ))
    .await;
    let Err(err_prob) = expired_tx_res else {
        return Err("deferred authz_valid_until trigger MUST roll back TX2".to_owned());
    };
    assert_eq!(err_prob.code, "axioma.auth.partner_staff_revoked");

    let (out_after, rec_after) = count_pod_effects(&cluster.su_pod1, &org_1).await?;
    assert_eq!(
        (out_after, rec_after),
        (out_before, rec_before),
        "0 outbox effects or COMPLETED receipts on rejected TX2 / dual-control decide"
    );
    let direct_tx2_rows: i64 = sqlx::query(
        "SELECT COUNT(*)::BIGINT AS c FROM public.cmd_receipt \
         WHERE org_id = $1 \
           AND idempotency_key IN ('direct_revoked_cmd_01', 'expired_valid_until_tx2_01')",
    )
    .bind(&org_1)
    .fetch_one(&cluster.su_pod1)
    .await
    .map_err(|e| e.to_string())?
    .try_get("c")
    .map_err(|e| e.to_string())?;
    assert_eq!(
        direct_tx2_rows, 0,
        "rejected direct CommandBus and expired authz_valid_until TX2 MUST leave 0 cmd_receipt rows"
    );

    cancel_a.cancel();
    cancel_b.cancel();
    cancel_c.cancel();
    Ok(())
}
