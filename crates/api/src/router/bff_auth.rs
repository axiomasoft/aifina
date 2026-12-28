//! Web BFF (`__Host-af_sess`, CSRF), PG `NOTIFY` `(generation, counter)` epoch cache, Step-Up JTI.
use crate::middleware::{current_epoch_secs, strip_bearer_scheme};
use crate::router::{ApiState, BearerSession};
use crate::wire::{jcs_json_response, jcs_problem_response};
use axum::http::{HeaderMap as H, HeaderValue, Method as M, Response, StatusCode as Sc, header};
use axum::{body::Body, extract::State};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use aifina_core::{ProblemDetails as P, TenantCtx as Ctx, WireMoney as Wm, jcs_sha256_hex};
use aifina_ports::HumanActorProof as Proof;
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use aifina_store_pg::{AUTH_EPOCH_NOTIFY_CHANNEL as CH, EpochPair as Ep, PgListener, PgPool, *};
use subtle::ConstantTimeEq;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken as Stop;
/// Mandatory `__Host-`-prefixed opaque BFF session cookie.
pub const BFF_SESSION_COOKIE_NAME: &str = "__Host-af_sess";
/// Mandatory CSRF header paired with `Sec-Fetch-Site: same-origin` and exact `Origin`.
pub const BFF_CSRF_HEADER_NAME: &str = "X-Axioma-CSRF";
const DEFAULT_BFF_ALLOWED_ORIGIN: &str = "https://app.aifina.ru";
const BFF_ALLOWED_ORIGINS_ENV: &str = "AIFINA_BFF_ALLOWED_ORIGINS";
const ACRS: &str = "urn:axioma:acr:stepup:mfa|urn:axioma:acr:stepup:otp|aal2|aal3";
const E_POL: &str = "aifina.auth.policy_epoch_stale";
const E_STF: &str = "aifina.auth.partner_staff_revoked";
mod sessions;
type BffRec = (BearerSession, Ep, Ep, String, i64);
type Res<T> = Result<T, P>;
pub(crate) type AuthRes<'a> = (BearerSession, Option<(Ep, Ep)>, Option<&'a str>);
/// Server-side Web BFF session store (0 JWTs stored in browser JS).
#[derive(Default)]
pub struct BffSessionStore(pub(super) Option<PgPool>);

impl BffSessionStore {
    /// Binds BFF sessions to the same control plane as the authentication epochs.
    #[must_use]
    pub fn with_cp_pool(pool: Option<PgPool>) -> Self {
        Self(pool)
    }
}

fn pr(c: &str, m: impl ToString, st: u16) -> P {
    P::from_code(c, m.to_string()).with_status(st)
}
fn u503(m: impl ToString) -> P {
    pr("aifina.infra.upstream_unavailable", m, 503)
}
fn hdr<'a>(h: &'a H, k: &str) -> Option<&'a str> {
    h.get(k)?.to_str().ok().map(str::trim)
}
fn eq_ct(a: &str, b: &str) -> bool {
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}
type EpochInner = (Option<PgPool>, HashMap<(String, String), Ep>);
/// Distributed `(generation, counter)` epoch cache with single-flight PG refresh (`503`).
#[derive(Default)]
pub struct DistributedAuthEpochCache {
    inner: Mutex<EpochInner>,
    lock: AsyncMutex<()>,
}
impl DistributedAuthEpochCache {
    /// Constructs a cache optionally bound to a Control Plane `PgPool`.
    #[must_use]
    pub fn with_cp_pool(p: Option<PgPool>) -> Self {
        Self {
            inner: Mutex::new((p, HashMap::new())),
            lock: AsyncMutex::new(()),
        }
    }
    /// Monotonically advances the cached `(generation, counter)` pair.
    pub fn observe_epoch(&self, k: &str, id: &str, pair: Ep) {
        let _ = self.inner.lock().map(|mut g| {
            let e = g.1.entry((k.into(), id.into())).or_default();
            *e = (*e).max(pair);
        });
    }
    /// Verifies `tok`: `< cached` -> `401`; `== cached` -> `Ok`; miss/`> cached` -> PG (`503`).
    pub async fn verify_epoch(&self, k: &str, id: &str, tok: Ep) -> Res<()> {
        let c = if k == "policy" { E_POL } else { E_STF };
        let stale = || pr(c, format!("{k} stale"), 401);
        let chk = || -> Res<Option<PgPool>> {
            let g = self.inner.lock().map_err(|_| u503("lock"))?;
            match g.1.get(&(k.into(), id.into())).copied() {
                Some(cur) if tok < cur => Err(stale()),
                Some(cur) if tok == cur => Ok(None),
                None if g.0.is_none() && tok >= Ep::default() => Ok(None),
                _ => g.0.clone().ok_or_else(|| u503("no cp")).map(Some),
            }
        };
        let Some(_) = chk()? else { return Ok(()) };
        let _g = self.lock.lock().await;
        let Some(pool) = chk()? else { return Ok(()) };
        let live = cp_get_auth_epoch(&pool, k, id).await;
        let live = live.map_err(|e| u503(e.detail))?;
        self.observe_epoch(k, id, live);
        if tok >= live { Ok(()) } else { Err(stale()) }
    }
}
/// Connects a direct PG `LISTEN aifina_auth_epoch_invalidation` consumer for production replicas.
pub async fn spawn_auth_epoch_listener(st: &ApiState, p: PgPool, stop: Stop) -> Res<()> {
    let (ep, ws) = (Arc::clone(&st.auth_epochs), Arc::clone(&st.ws_hub));
    let _ = ep.inner.lock().map(|mut g| g.0 = Some(p.clone()));
    let mut l = PgListener::connect_with(&p).await.map_err(u503)?;
    l.listen(CH).await.map_err(u503)?;
    tokio::spawn(async move {
        loop {
            let m = tokio::select! { biased; _ = stop.cancelled() => break, r = l.recv() => r };
            if let Ok(n) = m {
                if let Ok(v) = serde_json::from_str::<V>(n.payload()) {
                    let (k, id) = (v["scopeKind"].as_str(), v["scopeId"].as_str());
                    let g = v["generation"].as_u64().unwrap_or(1);
                    let c = v["counter"].as_u64().unwrap_or(1);
                    ep.observe_epoch(k.unwrap_or(""), id.unwrap_or(""), Ep::new(g, c));
                    ws.notify_partner_invalidation();
                }
            } else if let Ok(mut nl) = PgListener::connect_with(&p).await
                && nl.listen(CH).await.is_ok()
            {
                let _ = ep.inner.lock().map(|mut g| g.1.clear());
                l = nl;
            }
        }
    });
    Ok(())
}
/// Strict ASCII `Cookie` parser for `__Host-af_sess`; rejects 2+ with `400`.
pub fn parse_host_session_cookie(hdrs: &H) -> Res<Option<String>> {
    let mut vals = Vec::new();
    for hv in hdrs.get_all(header::COOKIE) {
        let s = hv
            .to_str()
            .map_err(|e| pr("aifina.validation.invalid_payload", e, 400))?;
        for (k, v) in s.split(';').filter_map(|p| p.split_once('=')) {
            if k.trim_matches([' ', '\t']) == BFF_SESSION_COOKIE_NAME {
                vals.push(v.trim_matches([' ', '\t']).to_owned());
            }
        }
    }
    if vals.len() > 1 {
        return Err(pr("aifina.auth.duplicate_session_cookie", "DUP", 400));
    }
    Ok(vals.into_iter().next().filter(|v| !v.is_empty()))
}
pub(crate) fn bff_origin_allowed_with_list(origin: Option<&str>, allowlist: Option<&str>) -> bool {
    let Some(origin) = origin.map(str::trim) else {
        return false;
    };
    if origin.is_empty() || origin == "null" {
        return false;
    }
    match allowlist {
        Some(list) if !list.trim().is_empty() => list
            .split(',')
            .map(str::trim)
            .filter(|allowed| !allowed.is_empty() && *allowed != "null" && *allowed != "*")
            .any(|allowed| eq_ct(allowed, origin)),
        _ => eq_ct(DEFAULT_BFF_ALLOWED_ORIGIN, origin),
    }
}

fn same_origin(h: &H) -> bool {
    hdr(h, "Sec-Fetch-Site") == Some("same-origin")
        && sessions::origin(h).is_ok_and(|o| hdr(h, "Origin") == Some(o.as_str()))
}

pub(crate) fn verify_expected_scope_headers(h: &H, sess: &BearerSession) -> Res<()> {
    if let Some(expected_org) = hdr(h, "X-Aifina-Org-Id").filter(|v| !v.is_empty())
        && !eq_ct(expected_org, sess.org_id.as_str())
    {
        return Err(pr(
            "aifina.auth.scope_mismatch",
            "session organization does not match expected scope",
            403,
        ));
    }
    if let Some(expected_actor) = hdr(h, "X-Aifina-Actor-Id").filter(|v| !v.is_empty())
        && !eq_ct(expected_actor, sess.actor_id.as_str())
    {
        return Err(pr(
            "aifina.auth.scope_mismatch",
            "session actor does not match expected scope",
            403,
        ));
    }
    Ok(())
}

fn clear_persona_override(st: &ApiState, session_id: &str) {
    if let Ok(mut g) = st.active_session_personas.lock() {
        g.remove(session_id);
    }
}

fn set_bff_response_headers(r: &mut Response<Body>, org_id: &str) {
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(hv) = HeaderValue::from_str(org_id) {
        r.headers_mut()
            .insert(header::HeaderName::from_static("x-aifina-org-id"), hv);
    }
}

pub(crate) async fn resolve_auth<'a>(st: &ApiState, h: &'a H, m: &M, now: i64) -> Res<AuthRes<'a>> {
    let cookie = parse_host_session_cookie(h)?;
    let u = |msg: &str| pr("aifina.auth.unauthenticated", msg, 401);
    if let Some(auth) = hdr(h, header::AUTHORIZATION.as_str()) {
        let tok = strip_bearer_scheme(auth).ok_or_else(|| u("Bearer"))?;
        #[cfg(test)]
        if tok.matches('.').count() != 2 {
            let s = st.lookup_bearer_session(tok).ok_or_else(|| u("unknown"))?;
            verify_expected_scope_headers(h, &s)?;
            return Ok((s, None, Some(tok)));
        }
        let (mut s, p, f, _) = st.oidc_jwks.verify_access_token(tok, now).await?;
        st.apply_session_persona_override(&mut s);
        verify_expected_scope_headers(h, &s)?;
        return Ok((s, Some((p, f)), Some(tok)));
    }
    let cid = cookie.ok_or_else(|| u("missing auth"))?;
    let (mut sess, pol, stf, csrf, _) = sessions::read(st, h, &cid, now).await?;
    st.apply_session_persona_override(&mut sess);
    let safe = matches!(*m, M::GET | M::HEAD | M::OPTIONS);
    if !safe {
        if !same_origin(h) {
            return Err(pr("aifina.auth.csrf_rejected", "ORIGIN_MISMATCH", 403));
        }
        if !eq_ct(hdr(h, BFF_CSRF_HEADER_NAME).unwrap_or(""), &csrf) {
            return Err(pr("aifina.auth.csrf_rejected", "CSRF_REJECTED", 403));
        }
    }
    verify_expected_scope_headers(h, &sess)?;
    Ok((sess, Some((pol, stf)), None))
}
/// Computes SHA-256 hex over RFC 8785 JCS of Step-Up binding fields.
pub fn compute_stepup_binding_digest(
    a: &str,
    d: &str,
    u: &str,
    o: &str,
    m: Option<&Wm>,
) -> Res<String> {
    let bad = |e: serde_json::Error| pr("aifina.validation.invalid_payload", e, 400);
    let mut v = json!({"actionCommand":a,"documentDigest":d,"principal":u,"orgId":o});
    if let Some(w) = m {
        v["amount"] = serde_json::to_value(w).map_err(bad)?;
    }
    let jcs = serde_json_canonicalizer::to_string(&v).map_err(bad)?;
    Ok(hex::encode(Sha256::digest(jcs.as_bytes())))
}
/// Verifies Step-Up JWS (`max_age=0`, `acr`, JCS+`WireMoney`) and consumes `jti` in PG.
pub async fn verify_and_consume_stepup_jws(
    st: &ApiState,
    ctx: &Ctx,
    act: &str,
    body: &V,
    jws: &str,
    now: i64,
) -> Res<Proof> {
    let vr = st.oidc_jwks.verify_jws::<V>(jws, now).await;
    let c = vr.map_err(|mut e| {
        e.status = if e.status == 401 { 403 } else { e.status };
        e
    })?;
    let s = |k: &str| c[k].as_str().unwrap_or("");
    let (jti, bd) = (s("jti"), s("binding_digest"));
    let (at, exp) = (
        c["auth_time"].as_i64().unwrap_or(0),
        c["exp"].as_i64().unwrap_or(0),
    );
    let (sub, org) = (ctx.actor_id.as_str(), ctx.org_id.as_str());
    const B: &str = "aifina.validation.invalid_payload";
    let av = body.get("amount").filter(|v| !v.is_null()).cloned();
    let amt = av.map(serde_json::from_value).transpose();
    let amt = amt.map_err(|e| pr(B, e, 400))?;
    let dd = jcs_sha256_hex(body).map_err(|e| pr(B, e, 400))?;
    let exp_d = compute_stepup_binding_digest(act, &dd, sub, org, amt.as_ref())?;
    let acr = ACRS.split('|').any(|x| x == s("acr"));
    let fresh = c["max_age"].as_i64() == Some(0) && acr && exp > now && at <= now + 5;
    let who = [s("sub"), s("org"), s("action_command")] == [sub, org, act];
    if !(fresh && now.saturating_sub(at) <= 300 && who && !jti.is_empty() && eq_ct(&exp_d, bd)) {
        return Err(pr("aifina.auth.step_up_required", "Step-Up invalid", 403));
    }
    let rtr = st.placement_router.as_deref();
    let cp = rtr.and_then(|r| r.cp_pool().cloned());
    let cp = cp.or_else(|| st.auth_epochs.inner.lock().ok()?.0.clone());
    let claimed = if let Some(p) = cp {
        let k = (jti, bd, ctx.correlation_id.as_str());
        cp_consume_stepup_jti(&p, k, (exp * 1000, now * 1000)).await?
    } else {
        st.jti_replay_store.check_and_insert(jti, now).is_ok()
    };
    let rp = || pr("aifina.auth.replay_detected", "REPLAY_DETECTED", 403);
    claimed.then_some(()).ok_or_else(rp)?;
    let proof = Proof {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        issued_at_epoch_seconds: at,
        max_age_seconds: 300,
        proof_token: jti.to_owned(),
    };
    st.authz.register_legacy_mfa_evidence(&proof);
    Ok(proof)
}
fn cookie_resp(st: Sc, body: &V, val: &str) -> Response<Body> {
    let mut r = jcs_json_response(st, body, &[]);
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let s = format!("{BFF_SESSION_COOKIE_NAME}={val}; Secure; HttpOnly; SameSite=Lax; Path=/");
    let _ = HeaderValue::from_str(&s).map(|hv| r.headers_mut().insert(header::SET_COOKIE, hv));
    r
}
type AppSt = State<Arc<ApiState>>;
pub(crate) async fn handle_bff_create_session(State(st): AppSt, h: H) -> Response<Body> {
    let f = async {
        let cookie = parse_host_session_cookie(&h)?;
        let now = current_epoch_secs(&st);
        if !same_origin(&h) {
            return Err(pr("aifina.auth.csrf_rejected", "ORIGIN_MISMATCH", 403));
        }
        if !h.contains_key(header::AUTHORIZATION) && hdr(&h, "X-Aifina-Restore") == Some("1") {
            let cid =
                cookie.ok_or_else(|| pr("aifina.auth.unauthenticated", "missing cookie", 401))?;
            let (mut s, _, _, csrf, exp) = sessions::read(&st, &h, &cid, now).await?;
            st.apply_session_persona_override(&mut s);
            verify_expected_scope_headers(&h, &s)?;
            crate::middleware::persona_and_entitlement::resolve_persona_and_sensitivity(
                &st, &s, now,
            )?;
            let mut r = jcs_json_response(
                Sc::OK,
                &json!({"sessionId":s.session_id.as_str(),"csrfToken":csrf,"expiresAtEpochSeconds":exp}),
                &[],
            );
            set_bff_response_headers(&mut r, s.org_id.as_str());
            return Ok(r);
        }
        let raw = hdr(&h, header::AUTHORIZATION.as_str()).and_then(strip_bearer_scheme);
        let tok = raw.ok_or_else(|| pr("aifina.auth.unauthenticated", "missing Bearer", 401))?;
        let (sess, pol, stf, t_exp) = st.oidc_jwks.verify_access_token(tok, now).await?;
        verify_expected_scope_headers(&h, &sess)?;
        let (oid, aid) = (sess.org_id.as_str(), sess.actor_id.as_str());
        st.auth_epochs.verify_epoch("policy", oid, pol).await?;
        st.auth_epochs.verify_epoch("staff", aid, stf).await?;
        crate::middleware::persona_and_entitlement::resolve_persona_and_sensitivity(
            &st, &sess, now,
        )?;
        let (exp, mut rnd) = (t_exp.min(now.saturating_add(8 * 3600)), [0u8; 64]);
        getrandom::fill(&mut rnd).map_err(u503)?;
        let (cid, csrf) = (B64.encode(&rnd[..32]), B64.encode(&rnd[32..]));
        let rec = (sess.clone(), pol, stf, csrf.clone(), exp);
        let replaced_sid = sessions::replace(&st, &h, cookie.as_deref(), &cid, &rec, now).await?;
        if let Some(old_sid) = replaced_sid {
            clear_persona_override(&st, &old_sid);
        }
        let b = json!({"sessionId":sess.session_id.as_str(),"csrfToken":csrf,"expiresAtEpochSeconds":exp});
        let mut r = cookie_resp(Sc::CREATED, &b, &cid);
        set_bff_response_headers(&mut r, sess.org_id.as_str());
        Ok::<_, P>(r)
    };
    f.await.unwrap_or_else(|p| {
        let mut r = jcs_problem_response(&p);
        r.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        r
    })
}
pub(crate) async fn handle_bff_logout(State(st): AppSt, h: H) -> Response<Body> {
    let revoked_sid = match sessions::revoke(&st, &h).await {
        Ok(sid) => sid,
        Err(p) => {
            let mut r = jcs_problem_response(&p);
            r.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return r;
        }
    };
    if let Some(sid) = revoked_sid {
        clear_persona_override(&st, &sid);
    }
    cookie_resp(Sc::OK, &json!({"loggedOut": true}), "; Max-Age=0")
}

#[cfg(test)]
mod tests {
    use super::{
        bff_origin_allowed_with_list, clear_persona_override, resolve_auth,
        verify_expected_scope_headers,
    };
    use crate::router::{ApiConfig, ApiState, BearerSession};
    use axum::http::{HeaderMap, HeaderValue, Method, header};
    use aifina_core::{ActorId, ActorKind, OrgId, SessionId, TenantId};
    use tokio_util::sync::CancellationToken;

    fn sample_session(org: OrgId, actor: ActorId) -> BearerSession {
        BearerSession {
            tenant_id: TenantId::generate(),
            org_id: org,
            actor_id: actor,
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "builtin.owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        }
    }

    #[test]
    fn bff_origin_allowlist_defaults_strict_and_rejects_wildcards_or_null() {
        assert!(bff_origin_allowed_with_list(
            Some("https://app.aifina.ru"),
            None
        ));
        assert!(!bff_origin_allowed_with_list(
            Some("https://127.0.0.1:35501"),
            None
        ));
        assert!(bff_origin_allowed_with_list(
            Some("https://app.aifina.ru"),
            Some("   ")
        ));
        let custom = Some("https://app.aifina.ru, https://127.0.0.1:35501, * , null");
        assert!(bff_origin_allowed_with_list(
            Some("https://127.0.0.1:35501"),
            custom
        ));
        assert!(bff_origin_allowed_with_list(
            Some("https://app.aifina.ru"),
            custom
        ));
        assert!(!bff_origin_allowed_with_list(
            Some("https://127.0.0.1:35501/"),
            custom
        ));
        assert!(!bff_origin_allowed_with_list(Some("null"), custom));
        assert!(!bff_origin_allowed_with_list(Some("*"), custom));
        assert!(!bff_origin_allowed_with_list(
            Some("https://evil.example"),
            custom
        ));
        assert!(!bff_origin_allowed_with_list(None, custom));
    }

    #[test]
    fn expected_scope_headers_reject_mismatched_org_or_actor() {
        let org_a = OrgId::generate();
        let org_b = OrgId::generate();
        let actor_a = ActorId::generate();
        let actor_b = ActorId::generate();
        let sess = sample_session(org_a.clone(), actor_a.clone());

        let empty = HeaderMap::new();
        assert!(verify_expected_scope_headers(&empty, &sess).is_ok());

        let mut ok = HeaderMap::new();
        ok.insert(
            "X-Aifina-Org-Id",
            HeaderValue::from_str(org_a.as_str()).unwrap(),
        );
        ok.insert(
            "X-Aifina-Actor-Id",
            HeaderValue::from_str(actor_a.as_str()).unwrap(),
        );
        assert!(verify_expected_scope_headers(&ok, &sess).is_ok());

        let mut bad_org = HeaderMap::new();
        bad_org.insert(
            "X-Aifina-Org-Id",
            HeaderValue::from_str(org_b.as_str()).unwrap(),
        );
        let err = verify_expected_scope_headers(&bad_org, &sess).unwrap_err();
        assert_eq!(err.status, 403);
        assert_eq!(err.code, "aifina.auth.scope_mismatch");

        let mut bad_actor = HeaderMap::new();
        bad_actor.insert(
            "X-Aifina-Actor-Id",
            HeaderValue::from_str(actor_b.as_str()).unwrap(),
        );
        let err = verify_expected_scope_headers(&bad_actor, &sess).unwrap_err();
        assert_eq!(err.status, 403);
        assert_eq!(err.code, "aifina.auth.scope_mismatch");
    }

    #[tokio::test]
    async fn resolve_auth_and_persona_override_cleanup_enforce_scope_binding() {
        let state = ApiState::new(ApiConfig::default(), CancellationToken::new());
        let org_a = OrgId::generate();
        let org_b = OrgId::generate();
        let actor_a = ActorId::generate();
        let sess = sample_session(org_a.clone(), actor_a.clone());
        let sid = sess.session_id.clone();
        state.register_bearer_session("tok_scope", sess);
        state.update_session_active_persona(&sid, "builtin.chief_accountant", false);
        assert_eq!(
            state.session_active_persona(&sid),
            Some(("builtin.chief_accountant".to_owned(), false))
        );
        clear_persona_override(&state, sid.as_str());
        assert!(state.session_active_persona(&sid).is_none());

        let mut h = HeaderMap::new();
        h.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer tok_scope"),
        );
        h.insert(
            "X-Aifina-Org-Id",
            HeaderValue::from_str(org_b.as_str()).unwrap(),
        );
        let err = resolve_auth(&state, &h, &Method::GET, 1_780_000_000)
            .await
            .unwrap_err();
        assert_eq!(err.status, 403);
        assert_eq!(err.code, "aifina.auth.scope_mismatch");

        h.insert(
            "X-Aifina-Org-Id",
            HeaderValue::from_str(org_a.as_str()).unwrap(),
        );
        h.insert(
            "X-Aifina-Actor-Id",
            HeaderValue::from_str(actor_a.as_str()).unwrap(),
        );
        let (resolved, _, _) = resolve_auth(&state, &h, &Method::POST, 1_780_000_000)
            .await
            .expect("matching expected scope succeeds");
        assert_eq!(resolved.org_id, org_a);
        assert_eq!(resolved.actor_id, actor_a);
    }
}
