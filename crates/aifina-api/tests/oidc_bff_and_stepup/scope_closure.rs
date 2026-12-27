//! F7/F8 regression tests: atomic session closure across A -> B -> A switches,
//! live role revocation on restore/login, expected scope binding, and B38 action status isolation.
use super::*;

async fn req_full(rb: reqwest::RequestBuilder) -> Res<(u16, Value, reqwest::header::HeaderMap)> {
    let r = rb.send().await?;
    let st = r.status().as_u16();
    let hdrs = r.headers().clone();
    let v = serde_json::from_slice(&r.bytes().await?).unwrap_or(Value::Null);
    Ok((st, v, hdrs))
}

fn cookie_pair(hdrs: &reqwest::header::HeaderMap) -> Res<String> {
    let sc = hdrs
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .ok_or("missing set-cookie")?;
    Ok(sc.split(';').next().ok_or("empty set-cookie")?.to_owned())
}

fn grant_chief(
    state: &ApiState,
    org: &aifina_core::OrgId,
    actor: &aifina_core::ActorId,
    id: &str,
) -> Res {
    state.authz.grant_role(
        aifina_authz::UserRoleAssignment {
            id: id.to_owned(),
            org_id: org.clone(),
            user_id: actor.to_string(),
            role_id: "builtin.chief_accountant".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "usr_root".into(),
            grant_reason: "a07a scope closure".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bff_scope_closure_rechecks_grants_atomically_replaces_cookie_and_binds_status() -> Res {
    let mut ctx_a = human_ctx("builtin.chief_accountant");
    let pod = "pod_a07a_scope";
    let (db, admin, _, _) = open_pg("aifina_a07a_scope", pod, &ctx_a).await?;

    let mut ctx_b = ctx_a.clone();
    ctx_b.org_id = aifina_core::OrgId::generate();
    ctx_b.session_id = aifina_core::SessionId::generate();
    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement(org_id,tenant_account_id,pod_id,db_name,placement_epoch,freeze_state)
         VALUES($1,$2,$3,$3,1,'ACTIVE')",
    )
    .bind(ctx_b.org_id.as_str())
    .bind(ctx_b.tenant_id.as_str())
    .bind(pod)
    .execute(&admin)
    .await?;
    aifina_store_pg::metadata_database::seed_pg_org_and_accounts(
        &admin,
        ctx_b.tenant_id.as_str(),
        ctx_b.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;

    let mut emp_b_in_b = ctx_b.clone();
    emp_b_in_b.actor_id = aifina_core::ActorId::generate();
    emp_b_in_b.session_id = aifina_core::SessionId::generate();
    let mut emp_b_in_a = ctx_a.clone();
    emp_b_in_a.actor_id = emp_b_in_b.actor_id.clone();
    emp_b_in_a.session_id = aifina_core::SessionId::generate();

    let key = SigningKey::from_bytes(&[0x33; 32]);
    let oidc = OidcServerConfig {
        jwks_json: Some(json!({"keys":[{"kty":"OKP","crv":"Ed25519","alg":"EdDSA","use":"sig","kid":"k1","x":B64.encode(key.verifying_key().to_bytes())}]}).to_string()),
        issuer: Some("https://portal.aifina.ru".into()),
        audience: Some("aifina-api".into()),
        jwks_url: None,
    };
    let stop = CancellationToken::new();
    let tmp = tempfile::tempdir()?;
    let lsk = test_signing_key();
    let mut nodes = Vec::new();
    let mut grant = None;
    for i in 0..2 {
        let cfg = (pod, tmp.path(), lsk.verifying_key());
        let st = Arc::new(boot(&db, cfg, oidc.clone(), &ctx_a, stop.clone()).await?);
        st.set_clock_override_epoch_secs(Some(NOW));
        st.set_entitlement_mode(&ctx_a.org_id, EntitlementMode::Active);
        st.set_entitlement_mode(&ctx_b.org_id, EntitlementMode::Active);
        st.authz
            .set_governance_mode(&ctx_a.org_id, SodGovernanceMode::SoloFasttrack);
        st.authz
            .set_governance_mode(&ctx_b.org_id, SodGovernanceMode::SoloFasttrack);
        grant_chief(&st, &ctx_a.org_id, &ctx_a.actor_id, &format!("a07a_aa_{i}"))?;
        grant_chief(&st, &ctx_b.org_id, &ctx_a.actor_id, &format!("a07a_ab_{i}"))?;
        grant_chief(
            &st,
            &ctx_b.org_id,
            &emp_b_in_b.actor_id,
            &format!("a07a_bb_{i}"),
        )?;
        grant_chief(
            &st,
            &ctx_a.org_id,
            &emp_b_in_b.actor_id,
            &format!("a07a_ba_{i}"),
        )?;
        if i == 0 {
            let raw = signed_license_for_account(
                &lsk,
                ctx_a.tenant_id.as_str(),
                1,
                "2029-12-31T23:59:59Z",
            )?;
            let env = serde_json::to_string(&serde_json::from_str::<Value>(&raw)?["envelope"])?;
            let est = st
                .entitlement_store
                .as_ref()
                .ok_or("missing entitlement store")?;
            est.activate_axlic_for_ctx(&ctx_a, &env, NOW).await?;
            grant = Some(seat::acquire(st.command_bus.as_ref(), &ctx_a).await?);
        }
        let addr = serve(build_router(st.clone()), stop.clone()).await?;
        nodes.push((st, addr));
    }
    let seat_hdr = aifina_core::canonicalize_jcs_string(&grant.ok_or("missing seat grant")?)?;
    let scope_a = aifina_store_pg::TenantPrologueCtx::from_verified_tenant_ctx(&ctx_a, 1, false)?;
    let mut tx = aifina_store_pg::begin_write_tx(&admin, &scope_a).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(
        aifina_testkit::primary_posting_scenario::evidence::seed(&ctx_a.org_id),
    ))
    .execute(tx.conn())
    .await?;
    tx.commit().await?;

    let (st1, a1) = &nodes[0];
    let (st2, a2) = &nodes[1];
    let client = reqwest::Client::new();
    let browser = |rb: reqwest::RequestBuilder| {
        rb.header("Host", "app.aifina.ru")
            .header("Origin", "https://app.aifina.ru")
            .header("Sec-Fetch-Site", "same-origin")
    };
    let post_session = |a: SocketAddr, tok: &str, old_ck: Option<&str>| {
        let mut rb =
            browser(client.post(format!("http://{a}/api/v1/auth/bff/session"))).bearer_auth(tok);
        if let Some(ck) = old_ck {
            rb = rb.header("Cookie", ck);
        }
        rb
    };
    let restore = |a: SocketAddr, ck: &str| {
        browser(client.post(format!("http://{a}/api/v1/auth/bff/session")))
            .header("Cookie", ck)
            .header("X-Aifina-Restore", "1")
    };

    // 1. Login to org A on node 1; verify X-Aifina-Org-Id and Cache-Control: no-store.
    ctx_a.session_id = aifina_core::SessionId::generate();
    let sid_a1 = ctx_a.session_id.clone();
    let jwt_a1 = jwt(&key, "k1", &ctx_a, (1, 1, 1, 1))?;
    let (st, body_a1, hdrs_a1) = req_full(post_session(*a1, &jwt_a1, None)).await?;
    assert_eq!(st, 201, "{body_a1}");
    assert_eq!(
        hdrs_a1.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        hdrs_a1.get("x-aifina-org-id").and_then(|v| v.to_str().ok()),
        Some(ctx_a.org_id.as_str())
    );
    let ck_a1 = cookie_pair(&hdrs_a1)?;
    let csrf_a1 = body_a1["csrfToken"].as_str().ok_or("csrf_a1")?.to_owned();

    // Perform a write in org A (F8: simulated dropped response, read outcome later).
    let attempt_key = "a07a-f8-doc-create-01";
    let draft_body = include_str!("../../../aifina-testkit/fixtures/primary_document/create.json");
    let (st, write_res, _) = req_full(
        browser(client.post(format!("http://{a1}/api/v1/docs/primary")))
            .header("Cookie", &ck_a1)
            .header(BFF_CSRF_HEADER_NAME, &csrf_a1)
            .header("X-Seat-Grant", &seat_hdr)
            .header("Idempotency-Key", attempt_key)
            .header("Content-Type", "application/json")
            .body(draft_body),
    )
    .await?;
    assert_eq!(st, 201, "{write_res}");
    let expected_receipt_id = write_res["meta"]["cmdReceiptId"]
        .as_str()
        .ok_or("cmdReceiptId")?
        .to_owned();

    // Record an in-process persona override on sid_a1 to verify cleanup on replace.
    st1.update_session_active_persona(&sid_a1, "builtin.chief_accountant", true);
    assert!(st1.session_active_persona(&sid_a1).is_some());

    // 2. F7: Switch A -> B carrying ck_a1 => old A session MUST be atomically revoked in PG.
    ctx_b.session_id = aifina_core::SessionId::generate();
    let jwt_b1 = jwt(&key, "k1", &ctx_b, (1, 1, 1, 1))?;
    let (st, body_b1, hdrs_b1) = req_full(post_session(*a1, &jwt_b1, Some(&ck_a1))).await?;
    assert_eq!(st, 201, "{body_b1}");
    assert_eq!(
        hdrs_b1.get("x-aifina-org-id").and_then(|v| v.to_str().ok()),
        Some(ctx_b.org_id.as_str())
    );
    let ck_b1 = cookie_pair(&hdrs_b1)?;
    let rev_a1: Option<i64> =
        sqlx::query_scalar("SELECT revoked_at FROM aifina_cp.bff_session WHERE session_id=$1")
            .bind(sid_a1.as_str())
            .fetch_one(&admin)
            .await?;
    assert_eq!(rev_a1, Some(NOW));
    assert!(st1.session_active_persona(&sid_a1).is_none());

    // Switch B -> A carrying ck_b1 => old B session is also atomically revoked.
    ctx_a.session_id = aifina_core::SessionId::generate();
    let sid_a2 = ctx_a.session_id.clone();
    let jwt_a2 = jwt(&key, "k1", &ctx_a, (1, 1, 1, 1))?;
    let (st, body_a2, hdrs_a2) = req_full(post_session(*a2, &jwt_a2, Some(&ck_b1))).await?;
    assert_eq!(st, 201, "{body_a2}");
    let ck_a2 = cookie_pair(&hdrs_a2)?;
    let rev_b1: Option<i64> =
        sqlx::query_scalar("SELECT revoked_at FROM aifina_cp.bff_session WHERE session_id=$1")
            .bind(ctx_b.session_id.as_str())
            .fetch_one(&admin)
            .await?;
    assert_eq!(rev_b1, Some(NOW));

    // Dormant tab wakes up with old ck_a1 on both replicas: restore, read, and write all fail 401.
    for addr in [*a1, *a2] {
        let (st, body, hdrs) = req_full(restore(addr, &ck_a1)).await?;
        assert_eq!(st, 401);
        assert!(body.get("csrfToken").is_none());
        assert_eq!(
            hdrs.get("cache-control").and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        assert_eq!(
            req(
                browser(client.get(format!("http://{addr}/api/v1/org/current")))
                    .header("Cookie", &ck_a1)
            )
            .await?
            .0,
            401
        );
        assert_eq!(
            req(
                browser(client.post(format!("http://{addr}/api/v1/docs/primary")))
                    .header("Cookie", &ck_a1)
                    .header(BFF_CSRF_HEADER_NAME, &csrf_a1)
                    .header("X-Seat-Grant", &seat_hdr)
                    .header("Idempotency-Key", "a07a-f7-stale-write-01")
                    .header("Content-Type", "application/json")
                    .body(draft_body)
            )
            .await?
            .0,
            401
        );
    }

    // 3. F7: Failed login with replayed sid (sid_a1) MUST NOT revoke the caller's live ck_a2.
    let (st, _, hdrs_dup) = req_full(post_session(*a1, &jwt_a1, Some(&ck_a2))).await?;
    assert_eq!(st, 401);
    assert_eq!(
        hdrs_dup.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let rev_a2: Option<i64> =
        sqlx::query_scalar("SELECT revoked_at FROM aifina_cp.bff_session WHERE session_id=$1")
            .bind(sid_a2.as_str())
            .fetch_one(&admin)
            .await?;
    assert_eq!(rev_a2, None);
    assert_eq!(req(restore(*a1, &ck_a2)).await?.0, 200);

    // 4. F7: Expected scope header mismatch rejects restore, reads, and status queries with 403.
    for (k, v) in [
        ("X-Aifina-Org-Id", ctx_b.org_id.as_str()),
        ("X-Aifina-Actor-Id", emp_b_in_b.actor_id.as_str()),
    ] {
        let (st, body, _) = req_full(restore(*a1, &ck_a2).header(k, v)).await?;
        assert_eq!(st, 403, "{k}:{body}");
        assert_eq!(body["code"], "aifina.auth.scope_mismatch");
        assert!(body.get("csrfToken").is_none());
        let (st, body, _) = req_full(
            browser(client.get(format!("http://{a1}/api/v1/actions/{attempt_key}/result")))
                .header("Cookie", &ck_a2)
                .header(k, v),
        )
        .await?;
        assert_eq!(st, 403, "{k}:{body}");
        assert_eq!(body["code"], "aifina.auth.scope_mismatch");
    }
    let (st, ok_res, ok_hdrs) = req_full(
        restore(*a1, &ck_a2)
            .header("X-Aifina-Org-Id", ctx_a.org_id.as_str())
            .header("X-Aifina-Actor-Id", ctx_a.actor_id.as_str()),
    )
    .await?;
    assert_eq!(st, 200, "{ok_res}");
    assert_eq!(
        ok_hdrs.get("x-aifina-org-id").and_then(|v| v.to_str().ok()),
        Some(ctx_a.org_id.as_str())
    );

    // 5. F7: Role revocation WITHOUT bumping auth_policy_epochs blocks restore AND login (403).
    for (st_node, _) in &nodes {
        st_node.authz.with_lock(|s| {
            Ok(s.registry.revoke_user_role(
                &ctx_a.org_id,
                ctx_a.actor_id.as_str(),
                "builtin.chief_accountant",
            ))
        })?;
    }
    let (st, rev_body, rev_hdrs) = req_full(restore(*a1, &ck_a2)).await?;
    assert_eq!(st, 403, "{rev_body}");
    assert!(rev_body.get("csrfToken").is_none());
    assert_eq!(
        rev_hdrs.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    ctx_a.session_id = aifina_core::SessionId::generate();
    let jwt_a_revoked = jwt(&key, "k1", &ctx_a, (1, 1, 1, 1))?;
    let (st, login_rev_body, _) = req_full(post_session(*a1, &jwt_a_revoked, None)).await?;
    assert_eq!(st, 403, "{login_rev_body}");

    // Re-grant role; persona override pointing to revoked role also blocks restore (403).
    for (i, (st_node, _)) in nodes.iter().enumerate() {
        grant_chief(
            st_node,
            &ctx_a.org_id,
            &ctx_a.actor_id,
            &format!("a07a_regrant_{i}"),
        )?;
    }
    st1.update_session_active_persona(&sid_a2, "builtin.treasurer", false);
    assert_eq!(req(restore(*a1, &ck_a2)).await?.0, 403);
    st1.update_session_active_persona(&sid_a2, "builtin.chief_accountant", true);
    let csrf_a2 = req_full(restore(*a1, &ck_a2)).await?.1["csrfToken"]
        .as_str()
        .ok_or("csrf_a2")?
        .to_owned();

    // 6. F8: Logout actor A, login employee B (org B then org A), verify zero leakage, then restore A.
    let (st, _, _) = req_full(
        browser(client.post(format!("http://{a1}/api/v1/auth/bff/logout")))
            .header("Cookie", &ck_a2)
            .header(BFF_CSRF_HEADER_NAME, &csrf_a2),
    )
    .await?;
    assert_eq!(st, 200);
    assert!(st1.session_active_persona(&sid_a2).is_none());
    assert_eq!(
        req(
            browser(client.get(format!("http://{a1}/api/v1/actions/{attempt_key}/result")))
                .header("Cookie", &ck_a2)
        )
        .await?
        .0,
        401
    );

    let jwt_emp_b_in_b = jwt(&key, "k1", &emp_b_in_b, (1, 1, 1, 1))?;
    let (st, _, hdrs_eb) = req_full(post_session(*a1, &jwt_emp_b_in_b, None)).await?;
    assert_eq!(st, 201);
    let ck_eb = cookie_pair(&hdrs_eb)?;
    let (st, eb_404, _) = req_full(
        browser(client.get(format!("http://{a1}/api/v1/actions/{attempt_key}/result")))
            .header("Cookie", &ck_eb),
    )
    .await?;
    assert_eq!(st, 404, "{eb_404}");
    assert!(!eb_404.to_string().contains(&expected_receipt_id));

    let jwt_emp_b_in_a = jwt(&key, "k1", &emp_b_in_a, (1, 1, 1, 1))?;
    let (st, _, hdrs_eba) = req_full(post_session(*a1, &jwt_emp_b_in_a, Some(&ck_eb))).await?;
    assert_eq!(st, 201);
    let ck_eba = cookie_pair(&hdrs_eba)?;
    let (st, eba_403, _) = req_full(
        browser(client.get(format!("http://{a1}/api/v1/actions/{attempt_key}/result")))
            .header("Cookie", &ck_eba),
    )
    .await?;
    assert_eq!(st, 403, "{eba_403}");
    assert!(!eba_403.to_string().contains(&expected_receipt_id));

    // Employee A logs back in (new session, same org/actor/role/policy_epoch) and gets exact same receipt.
    ctx_a.session_id = aifina_core::SessionId::generate();
    let jwt_a_return = jwt(&key, "k1", &ctx_a, (1, 1, 1, 1))?;
    let (st, _, hdrs_ar) = req_full(post_session(*a1, &jwt_a_return, Some(&ck_eba))).await?;
    assert_eq!(st, 201);
    let ck_ar = cookie_pair(&hdrs_ar)?;
    let (st, recovered, _) = req_full(
        browser(client.get(format!("http://{a1}/api/v1/actions/{attempt_key}/result")))
            .header("Cookie", &ck_ar)
            .header("X-Aifina-Org-Id", ctx_a.org_id.as_str())
            .header("X-Aifina-Actor-Id", ctx_a.actor_id.as_str()),
    )
    .await?;
    assert_eq!(st, 200, "{recovered}");
    assert_eq!(recovered["receiptId"], expected_receipt_id);
    assert_eq!(recovered["effects"], 1);
    assert_eq!(recovered["idempotencyReplayed"], true);
    let mut tx = aifina_store_pg::begin_read_tx(&admin, &scope_a).await?;
    let outbox_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sys_outbox WHERE org_id=$1 AND topic='docs.create_primary'",
    )
    .bind(ctx_a.org_id.as_str())
    .fetch_one(tx.conn())
    .await?;
    tx.commit().await?;
    assert_eq!(outbox_count, 1);

    // 7. Unconfirmed revocation (CP unavailable) fails closed with 503 and no-store.
    sqlx::raw_sql("REVOKE SELECT ON aifina_cp.bff_session FROM aifina_cp_runtime")
        .execute(&admin)
        .await?;
    let (st, body_503, hdrs_503) = req_full(restore(*a1, &ck_ar)).await?;
    assert_eq!(st, 503, "{body_503}");
    assert!(body_503.get("csrfToken").is_none());
    assert_eq!(
        hdrs_503.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    aifina_store_pg::apply_control_plane_migrations(&admin).await?;
    assert_eq!(req(restore(*a2, &ck_ar)).await?.0, 200);
    let _ = st2;
    stop.cancel();
    Ok(())
}
