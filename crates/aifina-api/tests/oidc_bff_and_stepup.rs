//! Production OIDC Ed25519 JWKS, Web BFF, 2-replica PG `NOTIFY` `< 1s` revocation, Step-Up JTI.
#[path = "support/cp_pg_fixture.rs"]
mod fix;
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
    let cl = json!({"sub":c.actor_id.as_str(),"ten":c.tenant_id.as_str(),"org":c.org_id.as_str(),"sid":c.session_id.as_str(),"role":"builtin.owner","actor_kind":"human","policy_epoch_gen":ep.0,"policy_epoch":ep.1,"staff_epoch_gen":ep.2,"staff_epoch":ep.3,"visible_direction_ids":"*","read_sensitive":true,"iss":"https://portal.aifina.ru","aud":"aifina-api","exp":NOW+900,"nbf":NOW-5});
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
    let (db, _, cp, _) = open_pg("aifina_oidc_bff", pod, &ctx).await?;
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
    for i in 0..2 {
        let p = (pod, tmp.path(), lsk.verifying_key());
        let s = Arc::new(boot(&db, p, oidc.clone(), &ctx, stop.clone()).await?);
        s.set_entitlement_mode(&ctx.org_id, EntitlementMode::Active);
        s.set_clock_override_epoch_secs(Some(NOW));
        let gm = SodGovernanceMode::SoloFasttrack;
        s.authz.set_governance_mode(&ctx.org_id, gm);
        if i == 0 {
            let ten = ctx.tenant_id.as_str();
            let raw = signed_license_for_account(&lsk, ten, 1, "2029-12-31T23:59:59Z")?;
            let env = serde_json::to_string(&serde_json::from_str::<Value>(&raw)?["envelope"])?;
            let st = s.entitlement_store.as_ref().ok_or("st")?;
            st.activate_axlic_for_ctx(&ctx, &env, NOW).await?;
        }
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
    let (s, jb, sc) = req(c.post(&u_bff).bearer_auth(&j1)).await?;
    assert!(s == 201 && sc.starts_with("__Host-af_sess=") && !sc.contains("Domain="));
    assert!(jb["accessToken"].is_null() && sc.contains("Secure; HttpOnly; SameSite=Lax; Path=/"));
    let ck = sc.split(';').next().ok_or("ck")?.to_owned();
    let cs = jb["csrfToken"].as_str().ok_or("c")?.to_owned();
    let dup = format!("{ck}; {BFF_SESSION_COOKIE_NAME}=tossed");
    let (s400, b400, _) = req(c.get(&u_cur).header("Cookie", &dup)).await?;
    assert!(s400 == 400 && b400["code"] == "aifina.auth.duplicate_session_cookie");
    let u_out = format!("http://{a1}/api/v1/auth/bff/logout");
    let ok_o = "https://app.aifina.ru";
    for (sfs, orig, tok, exp) in [
        ("", ok_o, cs.as_str(), 403),
        ("same-origin", "https://evil.example", cs.as_str(), 403),
        ("same-origin", ok_o, "no", 403),
        ("same-origin", ok_o, cs.as_str(), 200),
    ] {
        let mut rb = c.post(&u_out).header("Cookie", &ck).header("Origin", orig);
        rb = rb.header(BFF_CSRF_HEADER_NAME, tok);
        if !sfs.is_empty() {
            rb = rb.header("Sec-Fetch-Site", sfs);
        }
        let (got, jb, _) = req(rb).await?;
        assert!(got == exp && (exp != 403 || jb["code"] == "aifina.auth.csrf_rejected"));
    }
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
        if bg {
            let g2 = cp_bump_auth_epoch(&cp, "staff", sid, true).await?;
            assert_eq!((g2.generation, g2.counter), (2, 1));
            tokio::time::sleep(Duration::from_millis(50)).await;
            let old = jwt(&sk1, "k1", &ctx, (1, 1, 1, 999))?;
            assert_eq!(req(c.post(tu(a1)).bearer_auth(&old)).await?.0, 401);
        }
    }
    let j_ok = jwt(&sk1, "k1", &ctx, (1, 2, 2, 1))?;
    let (status, seat, _) = req(c
        .post(format!("http://{a1}/api/v1/licensing/seats/acquire"))
        .bearer_auth(&j_ok)
        .header("Idempotency-Key", "idem_stepup_seat")
        .header("Content-Type", "application/json")
        .body(aifina_core::canonicalize_jcs_string(
            &json!({"productCode":aifina_licensing::PRODUCT_CODE,
          "executionContextId":"workbench","clientKind":"web_browser"}),
        )?))
    .await?;
    assert_eq!(status, 200, "{seat}");
    let header = aifina_core::canonicalize_jcs_string(&seat)?;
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
        let rb = c.post(&u).bearer_auth(&j_ok).header("Idempotency-Key", k);
        let rb = rb
            .header("Content-Type", "application/json")
            .header("X-Seat-Grant", &header);
        let (got, jb, _) = req(rb.header("X-Human-Actor-Proof", p).body(b.clone())).await?;
        assert!(got == st && (cd.is_empty() || jb["code"] == cd), "{k}:{jb}");
    }
    const QJ: &str = "SELECT COUNT(*) FROM aifina_cp.auth_jti_seen WHERE jti=$1";
    let cnt: i64 = sqlx::query_scalar(QJ).bind(&jti).fetch_one(&cp).await?;
    assert_eq!(cnt, 1);
    stop.cancel();
    Ok(())
}
