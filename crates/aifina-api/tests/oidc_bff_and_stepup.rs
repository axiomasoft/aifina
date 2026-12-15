//! OIDC Ed25519 JWKS, Web BFF (`__Host-af_sess`, `400`, `403`), distributed PG `NOTIFY` `< 1s`
//! revocation across 2 replicas (HTTP+WS), and Step-Up `HumanActorProof` (`auth_jti_seen`).
use aifina_api::*;
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{CurrencyCode, jcs_sha256_hex, *};
use aifina_store_pg::{PgPool, apply_control_plane_migrations, cp_bump_auth_epoch};
use aifina_testkit::TestPg19;
use axum::{Router, body::Body, http::Request};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ed25519_dalek::SigningKey;
use futures_util::StreamExt;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, sync::OnceCell};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, protocol::Message};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
const DB: &str = "aifina_oidc_bff";
const PW: &str = "oidc_bff_pw";
const NOW: i64 = 1_780_000_000;
const TS: u64 = 1_780_000_000_000;
type Ids = (TenantId, OrgId, ActorId, SessionId);
type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
struct MockJwks(Mutex<Result<String, String>>);
impl JwksFetcher for MockJwks {
    fn fetch_jwks_json(&self) -> JwksFuture<'_> {
        let r = self
            .0
            .lock()
            .map(|g| g.clone())
            .unwrap_or(Err("lock".into()));
        Box::pin(async move { r })
    }
}
async fn cp_pool() -> Res<PgPool> {
    static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    static INIT: OnceCell<Result<(), String>> = OnceCell::const_new();
    let pg = PG
        .get_or_init(|| TestPg19::start("oidc-bff-stepup", DB, PW))
        .as_ref()
        .map_err(Clone::clone)?;
    INIT.get_or_init(|| async {
        let su = PgPool::connect(&pg.dsn(DB, "postgres", PW))
            .await
            .map_err(|e| e.to_string())?;
        let r = include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");
        for q in [r, "ALTER ROLE aifina_cp_runtime PASSWORD 'oidc_rt_pw';"] {
            sqlx::raw_sql(q)
                .execute(&su)
                .await
                .map_err(|e| e.to_string())?;
        }
        apply_control_plane_migrations(&su)
            .await
            .map_err(|e| e.to_string())
    })
    .await
    .as_ref()
    .map_err(Clone::clone)?;
    Ok(PgPool::connect(&pg.dsn(DB, "aifina_cp_runtime", "oidc_rt_pw")).await?)
}
fn mk_state(
    v: Arc<Ed25519JwksVerifier>,
    s: u64,
    stop: CancellationToken,
) -> Res<(Ids, Arc<ApiState>)> {
    let id = (
        TenantId::from_parts(TS, 0, s),
        OrgId::from_parts(TS, 0, s),
        ActorId::from_parts(TS, 0, s),
        SessionId::from_parts(TS, 0, s),
    );
    let st = ApiState::new(ApiConfig::default(), stop).with_oidc_jwks(v);
    st.set_clock_override_epoch_secs(Some(NOW));
    let asg = UserRoleAssignment {
        id: format!("asn_{}", id.2.as_str()),
        org_id: id.1.clone(),
        user_id: id.2.as_str().into(),
        role_id: "builtin.owner".into(),
        valid_from_secs: 0,
        valid_to_secs: None,
        granted_by: "usr_root".into(),
        grant_reason: "oidc".into(),
    };
    st.authz
        .grant_role(asg, SodGovernanceMode::ControlledMatrix)?;
    Ok((id, Arc::new(st)))
}
fn jwt(sk: &SigningKey, kid: &str, id: &Ids, ep: (u64, u64, u64, u64)) -> Res<String> {
    let cl = json!({
        "sub": id.2.as_str(), "ten": id.0.as_str(), "org": id.1.as_str(), "sid": id.3.as_str(),
        "role": "builtin.owner", "actor_kind": "human", "policy_epoch_gen": ep.0, "policy_epoch": ep.1,
        "staff_epoch_gen": ep.2, "staff_epoch": ep.3, "visible_direction_ids": "*", "read_sensitive": true,
        "iss": "https://portal.aifina.ru", "aud": "aifina-api", "exp": NOW + 900, "nbf": NOW - 5
    });
    Ok(sign_ed25519_jws(kid, Some("at+jwt"), &cl, sk)?)
}
async fn go(
    r: &Router,
    m: &str,
    u: &str,
    h: &[(&str, &str)],
    b: &str,
) -> Res<(u16, Value, String)> {
    let rb = h
        .iter()
        .fold(Request::builder().method(m).uri(u), |x, (k, v)| {
            x.header(*k, *v)
        });
    let res = r
        .clone()
        .oneshot(rb.body(Body::from(b.to_owned()))?)
        .await?;
    let sc = res
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let st = res.status().as_u16();
    let raw = res.into_body().collect().await?.to_bytes();
    Ok((st, serde_json::from_slice(&raw).unwrap_or(Value::Null), sc))
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ed25519_jwks_and_web_bff_security_contracts() -> Res {
    let sk = SigningKey::from_bytes(&[0x11u8; 32]);
    let okp = |kid, k: &SigningKey| json!({"kty":"OKP","crv":"Ed25519","alg":"EdDSA","use":"sig","kid":kid,"x":B64.encode(k.verifying_key().to_bytes())});
    let jwks = json!({"keys":[
        {"kty":"ML-DSA-65","kid":"pqc-1","pub":"AAAA"},
        {"kty":"RSA","kid":"rsa-1","n":"AAAA","e":"AQAB"},
        okp("ed-k1", &sk)
    ]})
    .to_string();
    let ring = JwksKeyRing::from_jwks_json(&jwks)?;
    assert_eq!(ring.len(), 1);
    let f = Arc::new(MockJwks(Mutex::new(Ok(jwks))));
    let v = Arc::new(
        Ed25519JwksVerifier::new(ring, Some(f.clone())).with_issuer_audience(
            Some("https://portal.aifina.ru".into()),
            Some("aifina-api".into()),
        ),
    );
    let (id, st) = mk_state(v.clone(), 1, CancellationToken::new())?;
    let (r, u) = (build_router(st), "/api/v1/org/current");
    let bearer = |k: &SigningKey, kid: &str| -> Res<String> {
        Ok(format!("Bearer {}", jwt(k, kid, &id, (1, 1, 1, 1))?))
    };
    let auth = bearer(&sk, "ed-k1")?;
    let h0 = B64.encode(r#"{"alg":"HS256","kid":"ed-k1"}"#);
    let hs = format!("Bearer {h0}.{}.{}", B64.encode("{}"), B64.encode([0u8; 64]));
    let fl = bearer(&sk, "unknown-flood")?;
    for (tok, exp) in [
        (&auth, 200),
        (&hs, 401),
        (&fl, 401),
        (&fl, 401),
        (&fl, 401),
        (&fl, 401),
    ] {
        let got = go(&r, "GET", u, &[("Authorization", tok)], "").await?.0;
        assert_eq!(got, exp);
    }
    assert_eq!(v.refresh_attempts(), 1);
    let sk2 = SigningKey::from_bytes(&[0x22u8; 32]);
    let next = json!({"keys": [okp("ed-k1", &sk), okp("ed-k2", &sk2)]}).to_string();
    *f.0.lock().map_err(|_| "lock")? = Ok(next);
    let rot = bearer(&sk2, "ed-k2")?;
    let rh = [("Authorization", rot.as_str())];
    let (c1, c2) = tokio::try_join!(go(&r, "GET", u, &rh, ""), go(&r, "GET", u, &rh, ""))?;
    assert_eq!((c1.0, c2.0, v.refresh_attempts()), (200, 200, 2));
    *f.0.lock().map_err(|_| "lock")? = Err("portal down".into());
    let dn = bearer(&sk, "fresh-down-kid")?;
    let r503 = go(&r, "GET", u, &[("Authorization", &dn)], "").await?;
    assert_eq!(r503.0, 503);
    assert_eq!(r503.1["code"], "aifina.infra.upstream_unavailable");
    let su = "/api/v1/auth/bff/session";
    let (s, b, sc) = go(&r, "POST", su, &[("Authorization", &auth)], "").await?;
    assert_eq!(s, 201);
    assert!(sc.starts_with(&format!("{BFF_SESSION_COOKIE_NAME}=")) && !sc.contains("Domain="));
    assert!(sc.contains("Secure; HttpOnly; SameSite=Lax; Path=/") && b["accessToken"].is_null());
    let ck = sc.split(';').next().ok_or("ck")?.to_owned();
    let csrf = b["csrfToken"].as_str().ok_or("csrf")?.to_owned();
    let dup = format!("{ck}; {BFF_SESSION_COOKIE_NAME}=tossed");
    let r400 = go(&r, "GET", u, &[("Cookie", &dup)], "").await?;
    assert_eq!(r400.0, 400);
    assert_eq!(r400.1["code"], "aifina.auth.duplicate_session_cookie");
    let lo = "/api/v1/auth/bff/logout";
    for (sfs, orig, tok, exp_st) in [
        ("", "https://app.aifina.ru", csrf.as_str(), 403),
        ("same-origin", "https://evil.example", csrf.as_str(), 403),
        ("same-origin", "https://app.aifina.ru", "wrong", 403),
        ("same-origin", "https://app.aifina.ru", csrf.as_str(), 200),
    ] {
        let mut h = vec![
            ("Cookie", ck.as_str()),
            ("Origin", orig),
            (BFF_CSRF_HEADER_NAME, tok),
        ];
        if !sfs.is_empty() {
            h.push(("Sec-Fetch-Site", sfs));
        }
        let res = go(&r, "POST", lo, &h, "").await?;
        assert_eq!(res.0, exp_st);
        assert!(exp_st != 403 || res.1["code"] == "aifina.auth.csrf_rejected");
    }
    Ok(())
}
async fn hget(c: &reqwest::Client, a: SocketAddr, j: &str) -> Res<u16> {
    let u = format!("http://{a}/api/v1/org/current");
    Ok(c.get(u).bearer_auth(j).send().await?.status().as_u16())
}
async fn open_ws(a: SocketAddr, j: &str, c: &reqwest::Client) -> Res<Ws> {
    let url = format!("http://{a}/api/v1/personas/ws-ticket");
    let raw = c.post(url).bearer_auth(j).send().await?.bytes().await?;
    let v: Value = serde_json::from_slice(&raw)?;
    let mut r = format!("ws://{a}/ws/v1/intents").into_client_request()?;
    let t = v["data"]["ticket"].as_str().ok_or("t")?;
    let proto = format!("aifina.intents.v1, ticket.{t}").parse()?;
    r.headers_mut().insert("Sec-WebSocket-Protocol", proto);
    Ok(tokio_tungstenite::connect_async(r).await?.0)
}
async fn wait_close(mut ws: Ws) -> Res<u16> {
    let fut = async move {
        while let Some(m) = ws.next().await {
            if let Ok(Message::Close(Some(f))) = m {
                return Ok::<u16, Box<dyn std::error::Error + Send + Sync>>(f.code.into());
            }
        }
        Err("no close".into())
    };
    tokio::time::timeout(Duration::from_millis(950), fut).await?
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn distributed_epoch_notify_two_replicas_and_stepup_jti_replay() -> Res {
    let cp = cp_pool().await?;
    let sk = SigningKey::from_bytes(&[0x33u8; 32]);
    let stop = CancellationToken::new();
    let mut ring = JwksKeyRing::default();
    ring.insert("k1", sk.verifying_key());
    let v = Arc::new(Ed25519JwksVerifier::new(ring, None));
    let (id, s1) = mk_state(v.clone(), 3, stop.clone())?;
    let (_, s2) = mk_state(v.clone(), 3, stop.clone())?;
    s1.authz
        .set_governance_mode(&id.1, SodGovernanceMode::SoloFasttrack);
    let r1 = build_router(s1.clone());
    let mut addrs = Vec::new();
    for s in [s1, s2] {
        spawn_auth_epoch_listener(cp.clone(), s.clone(), stop.clone()).await?;
        let l = TcpListener::bind("127.0.0.1:0").await?;
        addrs.push(l.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(l, build_router(s)).await;
        });
    }
    let (a1, a2) = (addrs[0], addrs[1]);
    let j1 = jwt(&sk, "k1", &id, (1, 1, 1, 1))?;
    let c = reqwest::Client::new();
    let (w1, w2) = tokio::try_join!(open_ws(a1, &j1, &c), open_ws(a2, &j1, &c))?;
    let t0 = Instant::now();
    let b0 = cp_bump_auth_epoch(&cp, "staff", id.2.as_str(), false).await?;
    assert_eq!(b0.counter, 2);
    let cl = tokio::try_join!(wait_close(w1), wait_close(w2))?;
    assert_eq!(cl, (4001, 4001));
    assert!(t0.elapsed() < Duration::from_secs(1));
    let st_after = (hget(&c, a1, &j1).await?, hget(&c, a2, &j1).await?);
    assert_eq!(st_after, (401, 401));
    let (_, s_cold) = mk_state(v, 3, stop.clone())?;
    s_cold.auth_epochs.set_cp_pool(cp.clone());
    let b1 = format!("Bearer {j1}");
    let rc = build_router(s_cold);
    let cold_h = [("Authorization", b1.as_str())];
    assert_eq!(
        go(&rc, "GET", "/api/v1/org/current", &cold_h, "").await?.0,
        401
    );
    let g2 = cp_bump_auth_epoch(&cp, "staff", id.2.as_str(), true).await?;
    assert_eq!((g2.generation, g2.counter), (2, 1));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let j_old = jwt(&sk, "k1", &id, (1, 1, 1, 999))?;
    let j_new = jwt(&sk, "k1", &id, (1, 1, 2, 1))?;
    let st_g2 = (hget(&c, a1, &j_old).await?, hget(&c, a2, &j_new).await?);
    assert_eq!(st_g2, (401, 200));
    let auth = format!("Bearer {j_new}");
    let body = json!({"amount": {"minor": "1250050", "currency": "RUB"}, "targets": [{"inn": "7707083893", "documentId": "pay_01J00000000000000000000001"}]});
    let amt = WireMoney {
        minor: 1_250_050,
        currency: CurrencyCode::parse("RUB")?,
    };
    let (sub, org) = (id.2.as_str(), id.1.as_str());
    let dd = jcs_sha256_hex(&body)?;
    let dig = compute_stepup_binding_digest("bank.payment.sign_send", &dd, sub, org, Some(&amt))?;
    let mk = |jti: &str, ma: Option<i64>| -> Res<String> {
        let cl = json!({"jti": jti, "sub": sub, "org": org, "sid": id.3.as_str(), "acr": "urn:axioma:acr:stepup:mfa", "auth_time": NOW, "max_age": ma, "exp": NOW + 120, "binding_digest": dig, "action_command": "bank.payment.sign_send"});
        Ok(sign_ed25519_jws("k1", Some("JWT"), &cl, &sk)?)
    };
    let (u, bs, jti) = (
        "/api/v1/bank/payment-orders/batch-sign",
        body.to_string(),
        format!("jti_stepup_{NOW}"),
    );
    let (p0, p1) = (mk("jti_no_ma", None)?, mk(&jti, Some(0))?);
    let bad = bs.replace("1250050", "1250051");
    let (a, ct, rep) = (
        auth.as_str(),
        "application/json",
        "aifina.auth.replay_detected",
    );
    for (k, p, b, st, code) in [
        ("idem_stepup_00000001", &p0, &bs, 403, ""),
        ("idem_stepup_00000002", &p1, &bad, 403, ""),
        ("idem_stepup_00000003", &p1, &bs, 201, ""),
        ("idem_stepup_00000004", &p1, &bs, 403, rep),
    ] {
        let h = [
            ("Authorization", a),
            ("Content-Type", ct),
            ("Idempotency-Key", k),
            ("X-Human-Actor-Proof", p),
        ];
        let (got, jb, _) = go(&r1, "POST", u, &h, b).await?;
        assert_eq!(got, st);
        assert!(code.is_empty() || jb["code"] == code);
    }
    let q = "SELECT COUNT(*) FROM aifina_cp.auth_jti_seen WHERE jti=$1";
    let cnt: i64 = sqlx::query_scalar(q).bind(&jti).fetch_one(&cp).await?;
    assert_eq!(cnt, 1);
    stop.cancel();
    Ok(())
}
