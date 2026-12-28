use super::*;

async fn check_permissions(admin: &sqlx::PgPool) -> Res {
    let owner: String = sqlx::query_scalar(
        "SELECT tableowner FROM pg_tables WHERE schemaname='aifina_cp' AND tablename='bff_session'",
    )
    .fetch_one(admin)
    .await?;
    assert_eq!(owner, "aifina_cp_owner");
    let grants: Vec<String> = sqlx::query_scalar(
        "SELECT grantee || ':' || privilege_type FROM information_schema.table_privileges
         WHERE table_schema='aifina_cp' AND table_name='bff_session'
         AND grantee <> 'aifina_cp_owner' ORDER BY 1",
    )
    .fetch_all(admin)
    .await?;
    assert_eq!(
        grants,
        ["aifina_cp_runtime:INSERT", "aifina_cp_runtime:SELECT"]
    );
    let updates: Vec<String> = sqlx::query_scalar(
        "SELECT grantee || ':' || column_name FROM information_schema.column_privileges
         WHERE table_schema='aifina_cp' AND table_name='bff_session'
         AND grantee <> 'aifina_cp_owner' AND privilege_type='UPDATE'",
    )
    .fetch_all(admin)
    .await?;
    assert_eq!(updates, ["aifina_cp_runtime:revoked_at"]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logout_without_license_and_under_authority_fence() -> Res {
    let mut ctx = human_ctx("builtin.owner");
    let pod = "pod_logout";
    let (db, admin, _, _) = open_pg("aifina_logout", pod, &ctx).await?;
    check_permissions(&admin).await?;
    let key = SigningKey::from_bytes(&[0x11; 32]);
    let oidc = OidcServerConfig {
        jwks_json: Some(json!({"keys":[{"kty":"OKP","crv":"Ed25519","alg":"EdDSA","use":"sig","kid":"k1","x":B64.encode(key.verifying_key().to_bytes())}]}).to_string()),
        issuer: Some("https://portal.aifina.ru".into()),
        audience: Some("aifina-api".into()),
        jwks_url: None,
    };
    let stop = CancellationToken::new();
    let tmp = tempfile::tempdir()?;
    let mut nodes = Vec::new();
    for _ in 0..2 {
        let config = (pod, tmp.path(), test_signing_key().verifying_key());
        let state = Arc::new(boot(&db, config, oidc.clone(), &ctx, stop.clone()).await?);
        state.set_clock_override_epoch_secs(Some(NOW));
        state.set_entitlement_mode(&ctx.org_id, EntitlementMode::ReadOnlyDeterministic);
        let addr = serve(build_router(state.clone()), stop.clone()).await?;
        nodes.push((state, addr));
    }
    let (state, addr) = &nodes[0];
    let client = reqwest::Client::new();
    let post = |action| {
        client
            .post(format!("http://{addr}/api/v1/auth/bff/{action}"))
            .header("Host", "app.aifina.ru")
            .header("Origin", "https://app.aifina.ru")
            .header("Sec-Fetch-Site", "same-origin")
    };
    for fenced in [false, true] {
        ctx.session_id = aifina_core::SessionId::generate();
        let token = jwt(&key, "k1", &ctx, (1, 1, 1, 1))?;
        let (status, body, set) = req(post("session").bearer_auth(token)).await?;
        assert_eq!(status, 201);
        let cookie = set.split(';').next().ok_or("cookie")?;
        let read = |a| {
            client
                .get(format!("http://{a}/api/v1/org/current"))
                .header("Host", "app.aifina.ru")
                .header("Cookie", cookie)
        };
        if fenced {
            state.enable_authority_enforcement(true);
            state.mark_org_authority_fenced(ctx.org_id.as_str(), "restore");
        }
        for (_, a) in &nodes {
            assert_eq!(req(read(*a)).await?.0, 200);
        }
        let logout = || post("logout").header("Cookie", cookie);
        assert_eq!(req(logout()).await?.0, 403);
        let csrf = body["csrfToken"].as_str().ok_or("csrf")?;
        let (status, result, cleared) = req(logout().header(BFF_CSRF_HEADER_NAME, csrf)).await?;
        assert_eq!(status, 200, "{}", result["code"]);
        assert_eq!(result, json!({"loggedOut":true}));
        assert!(cleared.contains("Max-Age=0"));
        aifina_store_pg::apply_control_plane_migrations(&admin).await?;
        check_permissions(&admin).await?;
        let revoked: Option<i64> =
            sqlx::query_scalar("SELECT revoked_at FROM aifina_cp.bff_session WHERE session_id=$1")
                .bind(ctx.session_id.as_str())
                .fetch_one(&admin)
                .await?;
        assert_eq!(revoked, Some(NOW));
        for (_, a) in &nodes {
            assert_eq!(req(read(*a)).await?.0, 401);
        }
    }
    stop.cancel();
    Ok(())
}
