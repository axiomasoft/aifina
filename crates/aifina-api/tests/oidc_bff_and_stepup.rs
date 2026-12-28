//! Production OIDC Ed25519 JWKS, Web BFF, 2-replica PG `NOTIFY` `< 1s` revocation, Step-Up JTI.
#[path = "support/cp_pg_fixture.rs"]
mod fix;
#[path = "oidc_bff_and_stepup/logout_admission.rs"]
mod logout_admission;
#[path = "oidc_bff_and_stepup/scope_closure.rs"]
mod scope_closure;
#[path = "support/seat.rs"]
mod seat;
use aifina_api::*;
use aifina_authz::SodGovernanceMode;
use aifina_core::{TenantCtx, WireMoney, jcs_sha256_hex};
use aifina_ports::EntitlementMode;
use aifina_store_pg::cp_bump_auth_epoch;
use axum::{Router, http::StatusCode as Sc, routing::get};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ed25519_dalek::SigningKey;
use fix::*;
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, atomic::AtomicU64, atomic::Ordering};
use std::time::{Duration, Instant};
use tokio::{net::TcpListener, sync::Notify};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, protocol::Message};
const NOW: i64 = 1_780_000_000;
fn jwt(sk: &SigningKey, kid: &str, c: &TenantCtx, ep: (u64, u64, u64, u64)) -> Res<String> {
    let cl = json!({"sub":c.actor_id.as_str(),"ten":c.tenant_id.as_str(),"org":c.org_id.as_str(),"sid":c.session_id.as_str(),"role":c.active_role_id,"actor_kind":"human","policy_epoch_gen":ep.0,"policy_epoch":ep.1,"staff_epoch_gen":ep.2,"staff_epoch":ep.3,"visible_direction_ids":"*","read_sensitive":true,"iss":"https://portal.aifina.ru","aud":"aifina-api","exp":NOW+900,"nbf":NOW-5});
    Ok(sign_ed25519_jws(kid, Some("at+jwt"), &cl, sk)?)
}
async fn req(rb: reqwest::RequestBuilder) -> Res<(u16, Value, String)> {
    let r = rb.send().await?;
    let h = r.headers().get("set-cookie").and_then(|v| v.to_str().ok());
    let (sc, st) = (h.unwrap_or("").to_owned(), r.status().as_u16());
    let v = serde_json::from_slice(&r.bytes().await?).unwrap_or(Value::Null);
    Ok((st, v, sc))
}
type CloseFut = tokio::task::JoinHandle<Res<u16>>;
async fn ws_close(a: SocketAddr, j: &str, c: &reqwest::Client) -> Res<CloseFut> {
    let u = format!("http://{a}/api/v1/personas/ws-ticket");
    let (st, v, _) = req(c.post(u).bearer_auth(j)).await?;
    assert_eq!(st, 201);
    let mut r = format!("ws://{a}/ws/v1/intents").into_client_request()?;
    let t = v["data"]["ticket"].as_str().ok_or("t")?;
    let p = format!("aifina.intents.v1, ticket.{t}").parse()?;
    r.headers_mut().insert("Sec-WebSocket-Protocol", p);
    let mut ws = tokio_tungstenite::connect_async(r).await?.0;
    Ok(tokio::spawn(async move {
        while let Some(m) = ws.next().await {
            if let Ok(Message::Close(Some(f))) = m {
                return Ok(f.code.into());
            }
        }
        Err("no close".into())
    }))
}
async fn serve(app: Router, stop: CancellationToken) -> Res<SocketAddr> {
    let l = TcpListener::bind("127.0.0.1:0").await?;
    let (a, g) = (l.local_addr()?, stop.cancelled_owned());
    tokio::spawn(async move {
        let _ = axum::serve(l, app).with_graceful_shutdown(g).await;
    });
    Ok(a)
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn production_oidc_jwks_web_bff_two_replica_revocation_and_stepup() -> Res {
    let (ctx, pod) = (human_ctx("builtin.owner"), "pod_oidc_01");
    let (db, admin, cp, _) = open_pg("aifina_oidc_bff", pod, &ctx).await?;
    let mut peer = ctx.clone();
    peer.org_id = aifina_core::OrgId::generate();
    peer.session_id = aifina_core::SessionId::generate();
    peer.active_role_id = "builtin.chief_accountant".into();
    sqlx::query("INSERT INTO aifina_cp.cp_tenant_placement(org_id,tenant_account_id,pod_id,db_name,placement_epoch,freeze_state) VALUES($1,$2,$3,$3,1,'ACTIVE')")
        .bind(peer.org_id.as_str()).bind(peer.tenant_id.as_str()).bind(pod).execute(&admin).await?;
    aifina_store_pg::metadata_database::seed_pg_org_and_accounts(
        &admin,
        peer.tenant_id.as_str(),
        peer.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    let sk1 = SigningKey::from_bytes(&[0x11; 32]);
    let sk2 = SigningKey::from_bytes(&[0x22; 32]);
    let stop = CancellationToken::new();
    let okp = |k, s: &SigningKey| json!({"kty":"OKP","crv":"Ed25519","alg":"EdDSA","use":"sig","kid":k,"x":B64.encode(s.verifying_key().to_bytes())});
    let jwks1 = json!({"keys":[{"kty":"ML-DSA-65","kid":"pqc-1","pub":"AAAA"},{"kty":"RSA","kid":"rsa-1","n":"AAAA","e":"AQAB"},okp("k1",&sk1)]}).to_string();
    assert_eq!(JwksKeyRing::from_jwks_json(&jwks1)?.0.len(), 1);
    let st0 = Mutex::new((Sc::OK, jwks1.clone(), false));
    let srv = Arc::new((st0, AtomicU64::new(0), Notify::new(), Notify::new()));
    let s2 = srv.clone();
    let ep = get(move || {
        let srv = s2.clone();
        async move {
            srv.1.fetch_add(1, Ordering::AcqRel);
            let (code, body, gate) = srv.0.lock().map(|x| x.clone()).unwrap_or_default();
            if gate {
                srv.2.notify_one();
                srv.3.notified().await;
            }
            (code, body)
        }
    });
    let app_j = Router::new().route("/.well-known/jwks.json", ep);
    let ja = serve(app_j, stop.clone()).await?;
    let (tmp, lsk) = (tempfile::tempdir()?, test_signing_key());
    let oidc = OidcServerConfig {
        jwks_url: Some(format!("http://{ja}/.well-known/jwks.json")),
        jwks_json: Some(jwks1),
        issuer: Some("https://portal.aifina.ru".into()),
        audience: Some("aifina-api".into()),
    };
    let mut addrs = Vec::new();
    let mut grant = None;
    let mut replicas = Vec::new();
    for i in 0..2 {
        let p = (pod, tmp.path(), lsk.verifying_key());
        let s = Arc::new(boot(&db, p, oidc.clone(), &ctx, stop.clone()).await?);
        s.set_entitlement_mode(&ctx.org_id, EntitlementMode::Active);
        s.set_clock_override_epoch_secs(Some(NOW));
        let gm = SodGovernanceMode::SoloFasttrack;
        s.authz.set_governance_mode(&ctx.org_id, gm);
        for company in [&ctx, &peer] {
            s.set_entitlement_mode(&company.org_id, EntitlementMode::Active);
            s.authz.grant_role(
                aifina_authz::UserRoleAssignment {
                    id: format!("asn_chief_{i}_{}", company.org_id),
                    org_id: company.org_id.clone(),
                    user_id: ctx.actor_id.to_string(),
                    role_id: "builtin.chief_accountant".into(),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "usr_root".into(),
                    grant_reason: "document".into(),
                },
                gm,
            )?;
        }
        if i == 0 {
            let ten = ctx.tenant_id.as_str();
            let raw = signed_license_for_account(&lsk, ten, 1, "2029-12-31T23:59:59Z")?;
            let env = serde_json::to_string(&serde_json::from_str::<Value>(&raw)?["envelope"])?;
            let st = s.entitlement_store.as_ref().ok_or("st")?;
            st.activate_axlic_for_ctx(&ctx, &env, NOW).await?;
            grant = Some(seat::acquire(s.command_bus.as_ref(), &ctx).await?);
        }
        replicas.push(s.clone());
        addrs.push(serve(build_router(s), stop.clone()).await?);
    }
    let ((a1, a2), c) = ((addrs[0], addrs[1]), reqwest::Client::new());
    let u_cur = format!("http://{a1}/api/v1/org/current");
    let j1 = jwt(&sk1, "k1", &ctx, (1, 1, 1, 1))?;
    let fl = jwt(&sk1, "unknown-flood", &ctx, (1, 1, 1, 1))?;
    let h0 = B64.encode(r#"{"alg":"HS256","kid":"k1"}"#);
    let hs = format!("{h0}.{}.{}", B64.encode("{}"), B64.encode([0u8; 64]));
    for t in [&j1, &hs, &fl, &fl, &fl, &fl] {
        let exp = if t == &j1 { 200 } else { 401 };
        assert_eq!(req(c.get(&u_cur).bearer_auth(t)).await?.0, exp);
    }
    assert_eq!(srv.1.load(Ordering::Acquire), 1);
    let jwks2 = json!({"keys":[okp("k1",&sk1),okp("k2",&sk2)]}).to_string();
    *srv.0.lock().map_err(|_| "l")? = (Sc::OK, jwks2, true);
    let rot = jwt(&sk2, "k2", &ctx, (1, 1, 1, 1))?;
    let sp = || {
        let (cc, uu, rr) = (c.clone(), u_cur.clone(), rot.clone());
        tokio::spawn(async move { req(cc.get(uu).bearer_auth(rr)).await.map(|x| x.0) })
    };
    let t1 = sp();
    srv.2.notified().await;
    let t2 = sp();
    tokio::time::sleep(Duration::from_millis(20)).await;
    srv.3.notify_waiters();
    let got = (t1.await??, t2.await??, srv.1.load(Ordering::Acquire));
    assert_eq!(got, (200, 200, 2));
    *srv.0.lock().map_err(|_| "l")? = (Sc::SERVICE_UNAVAILABLE, String::new(), false);
    let dn = jwt(&sk1, "down-kid", &ctx, (1, 1, 1, 1))?;
    let (s503, b503, _) = req(c.get(&u_cur).bearer_auth(&dn)).await?;
    assert!(s503 == 503 && b503["code"] == "aifina.infra.upstream_unavailable");
    let u_bff = format!("http://{a1}/api/v1/auth/bff/session");
    let mut chief = ctx.clone();
    chief.active_role_id = "builtin.chief_accountant".into();
    let token = jwt(&sk1, "k1", &chief, (1, 1, 1, 1))?;
    let origin = "https://app.aifina.ru";
    let browser = |r: reqwest::RequestBuilder| {
        r.header("Host", "app.aifina.ru")
            .header("Sec-Fetch-Site", "same-origin")
            .header("Origin", origin)
    };
    let login = |t: &str| browser(c.post(&u_bff)).bearer_auth(t);
    let (s, jb, sc) = req(login(&token)).await?;
    assert_eq!(s, 201, "{}", jb["code"]);
    assert!(s == 201 && sc.starts_with("__Host-af_sess=") && !sc.contains("Domain="));
    assert!(jb["accessToken"].is_null() && sc.contains("Secure; HttpOnly; SameSite=Lax; Path=/"));
    let ck = sc.split(';').next().ok_or("ck")?.to_owned();
    let cs = jb["csrfToken"].as_str().ok_or("c")?.to_owned();
    let dup = format!("{ck}; {BFF_SESSION_COOKIE_NAME}=tossed");
    let (s400, b400, _) = req(c.get(&u_cur).header("Cookie", &dup)).await?;
    assert!(s400 == 400 && b400["code"] == "aifina.auth.duplicate_session_cookie");
    let other = format!("http://{a2}/api/v1/org/current");
    assert_eq!(
        req(browser(c.get(&other)).header("Cookie", &ck)).await?.0,
        200
    );
    let restore = || {
        browser(c.post(format!("http://{a2}/api/v1/auth/bff/session")))
            .header("Cookie", &ck)
            .header("X-Aifina-Restore", "1")
    };
    let (status, body, set) = req(restore()).await?;
    assert!(status == 200 && body["csrfToken"] == cs && set.is_empty());
    replicas[1].set_clock_override_epoch_secs(Some(NOW + 900));
    assert_eq!(req(restore()).await?.0, 401);
    replicas[1].set_clock_override_epoch_secs(Some(NOW));
    sqlx::raw_sql("REVOKE SELECT ON aifina_cp.bff_session FROM aifina_cp_runtime")
        .execute(&admin)
        .await?;
    assert_eq!(req(restore()).await?.0, 503);
    aifina_store_pg::apply_control_plane_migrations(&admin).await?;
    assert_eq!(req(restore()).await?.0, 200);
    let header = aifina_core::canonicalize_jcs_string(&grant.as_ref().ok_or("missing grant")?)?;
    let saved = check_document(&admin, &chief, &header, &ck, &cs, [a1, a2]).await?;
    let doc = |addr| {
        format!(
            "http://{addr}/api/v1/docs/primary/{}",
            aifina_testkit::primary_posting_scenario::DOC
        )
    };
    let mut owner = ctx.clone();
    owner.session_id = aifina_core::SessionId::generate();
    for (actor, expected) in [(&owner, 403), (&peer, 404)] {
        let auth = jwt(&sk1, "k1", actor, (1, 1, 1, 1))?;
        let (status, _, cookie) = req(login(&auth)).await?;
        assert_eq!(status, 201);
        let (status, value, _) = req(
            browser(c.get(doc(a2))).header("Cookie", cookie.split(';').next().ok_or("cookie")?)
        )
        .await?;
        assert_eq!(status, expected, "{}", value["code"]);
        assert!(value["data"].is_null());
        if actor.org_id == peer.org_id {
            sqlx::query("UPDATE aifina_cp.cp_tenant_placement SET placement_epoch=placement_epoch+1 WHERE org_id=$1").bind(peer.org_id.as_str()).execute(&admin).await?;
            let read =
                browser(c.get(&other)).header("Cookie", cookie.split(';').next().ok_or("cookie")?);
            assert_eq!(req(read).await?.0, 401);
        }
    }
    let u_out = format!("http://{a1}/api/v1/auth/bff/logout");
    // Deferred failure aborts the real UPDATE at commit. A retry must still authenticate.
    sqlx::raw_sql("CREATE FUNCTION fail_logout() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'abort'; END $$;
        CREATE CONSTRAINT TRIGGER fail_logout AFTER UPDATE ON aifina_cp.bff_session DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION fail_logout()").execute(&admin).await?;
    let logout = || {
        browser(c.post(&u_out))
            .header("Cookie", &ck)
            .header(BFF_CSRF_HEADER_NAME, &cs)
    };
    let (status, _, set) = req(logout()).await?;
    assert_eq!(status, 503);
    assert!(set.is_empty());
    sqlx::raw_sql("DROP TRIGGER fail_logout ON aifina_cp.bff_session; DROP FUNCTION fail_logout()")
        .execute(&admin)
        .await?;
    assert_eq!(req(restore()).await?.0, 200);
    let ok_o = "https://app.aifina.ru";
    for (sfs, orig, tok, exp) in [
        ("", ok_o, cs.as_str(), 403),
        ("same-origin", "https://evil.example", cs.as_str(), 403),
        ("same-origin", ok_o, "no", 403),
    ] {
        let mut rb = c
            .post(&u_out)
            .header("Host", "app.aifina.ru")
            .header("Cookie", &ck)
            .header("Origin", orig);
        rb = rb.header(BFF_CSRF_HEADER_NAME, tok);
        if !sfs.is_empty() {
            rb = rb.header("Sec-Fetch-Site", sfs);
        }
        let (got, jb, _) = req(rb).await?;
        assert!(got == exp && (exp != 403 || jb["code"] == "aifina.auth.csrf_rejected"));
    }
    // Discard the committed response, including Set-Cookie, then retry with the old cookie.
    drop(logout().send().await?);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM aifina_cp.bff_session WHERE revoked_at IS NOT NULL",
    )
    .fetch_one(&admin)
    .await?;
    assert_eq!(count, 1);
    // Cold compatible reader after cutover, with no inherited in-process state.
    let p = (pod, tmp.path(), lsk.verifying_key());
    let cold = boot(&db, p, oidc, &ctx, stop.clone()).await?;
    cold.set_clock_override_epoch_secs(Some(NOW));
    cold.authz
        .set_governance_mode(&ctx.org_id, SodGovernanceMode::SoloFasttrack);
    cold.authz.grant_role(
        aifina_authz::UserRoleAssignment {
            id: "asn_chief_cold".into(),
            org_id: ctx.org_id.clone(),
            user_id: ctx.actor_id.to_string(),
            role_id: "builtin.chief_accountant".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "usr_root".into(),
            grant_reason: "document".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    let restarted = serve(build_router(Arc::new(cold)), stop.clone()).await?;
    let resume = |cookie: &str| {
        browser(c.post(format!("http://{restarted}/api/v1/auth/bff/session")))
            .header("Cookie", cookie)
            .header("X-Aifina-Restore", "1")
    };
    assert_eq!(req(resume(&ck)).await?.0, 401);
    for addr in [a1, a2] {
        let read = browser(c.get(doc(addr))).header("Cookie", &ck);
        assert_eq!(req(read).await?.0, 401);
        let stale = browser(c.post(format!("{}/post", doc(addr))))
            .header("Cookie", &ck)
            .header(BFF_CSRF_HEADER_NAME, &cs)
            .header("X-Seat-Grant", &header)
            .header("Idempotency-Key", "primary-post-test")
            .header("Content-Type", "application/json")
            .body(include_str!(
                "../../aifina-testkit/fixtures/primary_document/post.json"
            ));
        assert_eq!(req(stale).await?.0, 401);
        let write = browser(c.post(format!("http://{addr}/api/v1/auth/bff/logout")))
            .header("Cookie", &ck)
            .header(BFF_CSRF_HEADER_NAME, &cs);
        assert_eq!(req(write).await?.0, 401);
    }
    assert_eq!(req(restore()).await?.0, 401);
    assert_eq!(req(login(&token)).await?.0, 401);
    chief.session_id = aifina_core::SessionId::generate();
    let fresh = jwt(&sk1, "k1", &chief, (1, 1, 1, 1))?;
    let (a, b) = tokio::try_join!(req(login(&fresh)), req(login(&fresh)))?;
    assert!(matches!((a.0, b.0), (201, 401) | (401, 201)));
    let fresh_cookie = if a.0 == 201 { a.2 } else { b.2 };
    let fresh_cookie = fresh_cookie.split(';').next().ok_or("cookie")?;
    assert_eq!(
        req(browser(c.get(&other)).header("Cookie", fresh_cookie))
            .await?
            .0,
        200
    );
    assert_eq!(req(resume(fresh_cookie)).await?.0, 200);
    let (status, reopened, _) = req(browser(c.get(doc(a1))).header("Cookie", fresh_cookie)).await?;
    assert_eq!(status, 200);
    assert_eq!(reopened["data"], saved);
    let tu = |a: SocketAddr| format!("http://{a}/api/v1/personas/ws-ticket");
    let j2 = jwt(&sk1, "k1", &ctx, (1, 1, 2, 1))?;
    for (k, sid, tok, bg) in [
        ("staff", ctx.actor_id.as_str(), j1, true),
        ("policy", ctx.org_id.as_str(), j2, false),
    ] {
        let (w1, w2) = tokio::try_join!(ws_close(a1, &tok, &c), ws_close(a2, &tok, &c))?;
        let t0 = Instant::now();
        assert_eq!(cp_bump_auth_epoch(&cp, k, sid, false).await?.counter, 2);
        let d = Duration::from_millis(950);
        let (r1, r2) = tokio::time::timeout(d, async { tokio::try_join!(w1, w2) }).await??;
        assert!((r1?, r2?) == (4001, 4001) && t0.elapsed() < Duration::from_secs(1));
        assert_eq!(req(c.post(tu(a1)).bearer_auth(&tok)).await?.0, 401);
        assert_eq!(req(c.post(tu(a2)).bearer_auth(&tok)).await?.0, 401);
        assert_eq!(
            req(browser(c.get(doc(a2))).header("Cookie", fresh_cookie))
                .await?
                .0,
            401
        );
        if bg {
            let g2 = cp_bump_auth_epoch(&cp, "staff", sid, true).await?;
            assert_eq!((g2.generation, g2.counter), (2, 1));
            tokio::time::sleep(Duration::from_millis(50)).await;
            let old = jwt(&sk1, "k1", &ctx, (1, 1, 1, 999))?;
            assert_eq!(req(c.post(tu(a1)).bearer_auth(&old)).await?.0, 401);
        }
    }
    let header = aifina_core::canonicalize_jcs_string(&grant.ok_or("missing grant")?)?;
    let j_ok = jwt(&sk1, "k1", &ctx, (1, 2, 2, 1))?;
    let body = json!({"amount":{"minor":"1250050","currency":"RUB"},"targets":[{"inn":"7707083893","documentId":"pay_01J00000000000000000000001"}]});
    let amt: WireMoney = serde_json::from_value(body["amount"].clone())?;
    let (sub, org) = (ctx.actor_id.as_str(), ctx.org_id.as_str());
    let dd = jcs_sha256_hex(&body)?;
    let dig = compute_stepup_binding_digest("bank.payment.sign_send", &dd, sub, org, Some(&amt))?;
    let mk = |jti: &str, ma: Option<i64>| -> Res<String> {
        let cl = json!({"jti":jti,"sub":sub,"org":org,"sid":ctx.session_id.as_str(),"acr":"urn:axioma:acr:stepup:mfa","auth_time":NOW,"max_age":ma,"exp":NOW+120,"binding_digest":dig,"action_command":"bank.payment.sign_send"});
        Ok(sign_ed25519_jws("k1", Some("JWT"), &cl, &sk1)?)
    };
    let u = format!("http://{a1}/api/v1/bank/payment-orders/batch-sign");
    let (bs, jti) = (body.to_string(), format!("jti_su_{NOW}"));
    let (p0, p1) = (mk("jti_no_ma", None)?, mk(&jti, Some(0))?);
    let bad = bs.replace("1250050", "1250051");
    let rep = "aifina.auth.replay_detected";
    for (k, p, b, st, cd) in [
        ("idem_stepup_case_01", &p0, &bs, 403, ""),
        ("idem_stepup_case_02", &p1, &bad, 403, ""),
        ("idem_stepup_case_03", &p1, &bs, 201, ""),
        ("idem_stepup_case_04", &p1, &bs, 403, rep),
    ] {
        let rb = c
            .post(&u)
            .bearer_auth(&j_ok)
            .header("X-Seat-Grant", &header)
            .header("Idempotency-Key", k);
        let rb = rb.header("Content-Type", "application/json");
        let (got, jb, _) = req(rb.header("X-Human-Actor-Proof", p).body(b.clone())).await?;
        assert!(got == st && (cd.is_empty() || jb["code"] == cd), "{k}:{jb}");
    }
    const QJ: &str = "SELECT COUNT(*) FROM aifina_cp.auth_jti_seen WHERE jti=$1";
    let cnt: i64 = sqlx::query_scalar(QJ).bind(&jti).fetch_one(&cp).await?;
    assert_eq!(cnt, 1);
    stop.cancel();
    Ok(())
}

async fn check_document(
    admin: &aifina_store_pg::PgPool,
    ctx: &TenantCtx,
    seat: &str,
    ck: &str,
    csrf: &str,
    [a, b]: [SocketAddr; 2],
) -> Res<Value> {
    use aifina_testkit::primary_posting_scenario::{DOC, evidence::seed};
    let scope = aifina_store_pg::TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)?;
    let mut tx = aifina_store_pg::begin_write_tx(admin, &scope).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(seed(&ctx.org_id)))
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    let c = reqwest::Client::new();
    let root = |addr| format!("http://{addr}/api/v1/docs/primary");
    let read = |addr| {
        c.get(format!("{}/{DOC}", root(addr)))
            .header("Host", "app.aifina.ru")
            .header("Cookie", ck)
    };
    let write = |url: String, key: &str, data: &str| {
        c.post(url)
            .header("Host", "app.aifina.ru")
            .header("Cookie", ck)
            .header("Origin", "https://app.aifina.ru")
            .header("Sec-Fetch-Site", "same-origin")
            .header(BFF_CSRF_HEADER_NAME, csrf)
            .header("X-Seat-Grant", seat)
            .header("Idempotency-Key", key)
            .header("Content-Type", "application/json")
            .body(data.to_owned())
    };
    let draft = include_str!("../../aifina-testkit/fixtures/primary_document/create.json");
    let post = include_str!("../../aifina-testkit/fixtures/primary_document/post.json");
    let (status, v, _) = req(write(root(a), "primary-draft-test", draft)).await?;
    assert_eq!(status, 201, "{v}");
    let (status, v, _) = req(read(a)).await?;
    assert_eq!(status, 200, "{v}");
    let save = || write(format!("{}/{DOC}/post", root(b)), "primary-post-test", post);
    let mut misplaced = save().build()?;
    misplaced
        .headers_mut()
        .insert("host", "wrong.example".parse()?);
    let denied = c.execute(misplaced).await?;
    assert_eq!(denied.status(), Sc::UNAUTHORIZED);
    let problem: Value = serde_json::from_slice(&denied.bytes().await?)?;
    assert_eq!(problem["code"], "aifina.auth.unauthenticated");
    assert_eq!(req(read(b)).await?.1["data"], v["data"]);
    let (status, v, _) = req(save()).await?;
    assert_eq!(status, 200, "{v}");
    let (status, replay, _) = req(save()).await?;
    assert_eq!(status, 200);
    assert_eq!(replay["data"], v["data"]);
    assert!(!v["data"].is_null());
    let conflict = write(
        format!("{}/{DOC}/post", root(b)),
        "primary-post-conflict",
        post,
    );
    assert_eq!(req(conflict).await?.0, 409);
    let mut tx = aifina_store_pg::begin_read_tx(admin, &scope).await?;
    let effects: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sys_outbox WHERE org_id=$1 AND topic='docs.post_primary'",
    )
    .bind(ctx.org_id.as_str())
    .fetch_one(tx.conn())
    .await?;
    assert_eq!(effects, 1);
    tx.commit().await?;
    let (status, saved, _) = req(read(b)).await?;
    assert_eq!(status, 200);
    assert!(!saved["data"].is_null());
    Ok(saved["data"].clone())
}
