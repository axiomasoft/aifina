//! Web BFF (`__Host-af_sess`, CSRF), distributed `(generation, counter)` PG `NOTIFY` epoch cache,
//! and Step-Up `HumanActorProof` (`max_age=0`, `acr`, JCS+`WireMoney`, `auth_jti_seen`).

use crate::{
    middleware::current_epoch_secs,
    router::{ApiState, BearerSession},
    wire::{jcs_json_response, jcs_problem_response},
};
use aifina_core::{ActorId, ProblemDetails, TenantCtx, WireMoney, jcs_sha256_hex};
use aifina_ports::HumanActorProof;
use aifina_store_pg::{
    AUTH_EPOCH_NOTIFY_CHANNEL, EpochPair, PgListener, PgPool, cp_consume_stepup_jti,
    cp_get_auth_epoch,
};
use axum::body::Body;
use axum::extract::State;
use axum::http::header::{AUTHORIZATION, COOKIE, ORIGIN, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, Method, Response, StatusCode};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use subtle::ConstantTimeEq;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

/// Mandatory `__Host-`-prefixed opaque BFF session cookie.
pub const BFF_SESSION_COOKIE_NAME: &str = "__Host-af_sess";
/// Mandatory CSRF header paired with `Sec-Fetch-Site: same-origin` and exact `Origin`.
pub const BFF_CSRF_HEADER_NAME: &str = "X-Axioma-CSRF";
const BFF_TTL: i64 = 8 * 3600;
const STEPUP_MAX_AGE: i64 = 300;
type BffRec = (BearerSession, EpochPair, EpochPair, String, i64);
type EpochMap = HashMap<(String, String), EpochPair>;
/// Server-side Web BFF session store (0 JWTs stored in browser JS).
#[derive(Default)]
pub struct BffSessionStore(Mutex<HashMap<String, BffRec>>);
fn prob(c: &str, m: impl Into<String>, st: u16) -> ProblemDetails {
    ProblemDetails::from_code(c, m).with_status(st)
}
fn u503(m: impl ToString) -> ProblemDetails {
    prob("aifina.infra.upstream_unavailable", m.to_string(), 503)
}
fn epoch_err(k: &str) -> ProblemDetails {
    let c = if k == "policy" {
        "aifina.auth.policy_epoch_stale"
    } else {
        "aifina.auth.partner_staff_revoked"
    };
    prob(c, format!("{k} stale"), 401)
}
fn hdr<'a>(h: &'a HeaderMap, k: &str) -> Option<&'a str> {
    h.get(k).and_then(|v| v.to_str().ok()).map(str::trim)
}
fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}
/// Distributed `(generation, counter)` epoch cache with single-flight PG refresh (`503` fail-closed).
#[derive(Default)]
pub struct DistributedAuthEpochCache {
    inner: Mutex<(Option<PgPool>, EpochMap)>,
    lock: AsyncMutex<()>,
}

impl DistributedAuthEpochCache {
    /// Attaches a Control Plane `PgPool` for single-flight epoch refresh.
    pub fn set_cp_pool(&self, pool: PgPool) {
        if let Ok(mut g) = self.inner.lock() {
            g.0 = Some(pool);
        }
    }
    /// Returns a cloned Control Plane `PgPool`, if attached.
    #[must_use]
    pub fn cp_pool(&self) -> Option<PgPool> {
        self.inner.lock().ok()?.0.clone()
    }
    /// Monotonically advances the cached `(generation, counter)` pair.
    pub fn observe_epoch(&self, kind: &str, id: &str, pair: EpochPair) {
        if let Ok(mut g) = self.inner.lock() {
            let e = g.1.entry((kind.into(), id.into())).or_default();
            if pair > *e {
                *e = pair;
            }
        }
    }
    pub(crate) fn cached_flat_epoch(&self, k: &str, id: &str) -> u64 {
        let m = self.inner.lock().ok();
        let cur = m.and_then(|g| g.1.get(&(k.into(), id.into())).copied());
        flatten_epoch_pair(cur.unwrap_or_default())
    }
    fn check(&self, k: &str, id: &str, tok: EpochPair) -> Result<bool, ProblemDetails> {
        let Ok(g) = self.inner.lock() else {
            return Err(u503("epoch lock"));
        };
        match g.1.get(&(k.into(), id.into())).copied() {
            Some(cur) if tok < cur => Err(epoch_err(k)),
            Some(cur) => Ok(tok == cur),
            None if g.0.is_some() => Ok(false),
            None => Ok(tok == EpochPair::default()),
        }
    }
    /// Verifies `tok`: `< cached` -> `401`; `== cached` -> `Ok`; miss/`> cached` -> PG refresh (`503`).
    pub async fn verify_epoch(
        &self,
        k: &str,
        id: &str,
        tok: EpochPair,
    ) -> Result<(), ProblemDetails> {
        if self.check(k, id, tok)? {
            return Ok(());
        }
        let _g = self.lock.lock().await;
        if self.check(k, id, tok)? {
            return Ok(());
        }
        let pool = self.cp_pool().ok_or_else(|| u503("no cp"))?;
        let live = cp_get_auth_epoch(&pool, k, id)
            .await
            .map_err(|e| u503(e.detail))?;
        self.observe_epoch(k, id, live);
        if tok < live {
            Err(epoch_err(k))
        } else {
            Ok(())
        }
    }
}

/// Connects a direct PG `LISTEN aifina_auth_epoch_invalidation` consumer (bypassing poolers).
pub async fn spawn_auth_epoch_listener(
    pool: PgPool,
    st: Arc<ApiState>,
    stop: CancellationToken,
) -> Result<(), ProblemDetails> {
    st.auth_epochs.set_cp_pool(pool.clone());
    let mut l = PgListener::connect_with(&pool).await.map_err(u503)?;
    l.listen(AUTH_EPOCH_NOTIFY_CHANNEL).await.map_err(u503)?;
    tokio::spawn(async move {
        loop {
            let msg = tokio::select! { biased; _ = stop.cancelled() => break, m = l.recv() => m };
            let Ok(n) = msg else {
                if let Ok(mut nl) = PgListener::connect_with(&pool).await
                    && nl.listen(AUTH_EPOCH_NOTIFY_CHANNEL).await.is_ok()
                {
                    l = nl;
                }
                continue;
            };
            let Ok(v) = serde_json::from_str::<Value>(n.payload()) else {
                continue;
            };
            let (k, id) = (
                v["scopeKind"].as_str().unwrap_or(""),
                v["scopeId"].as_str().unwrap_or(""),
            );
            let p = EpochPair::new(
                v["generation"].as_u64().unwrap_or(1),
                v["counter"].as_u64().unwrap_or(1),
            );
            st.auth_epochs.observe_epoch(k, id, p);
            if k == "staff"
                && let Ok(a) = ActorId::parse(id)
            {
                st.ws_hub.bump_staff_epoch(&a, flatten_epoch_pair(p));
            } else {
                st.ws_hub.notify_partner_invalidation();
            }
        }
    });
    Ok(())
}

/// Maps `(generation, counter)` monotonically to a `u64` for WS ticket revocation checks.
#[must_use]
pub fn flatten_epoch_pair(p: EpochPair) -> u64 {
    p.generation
        .saturating_sub(1)
        .saturating_mul(1_000_000_000)
        .saturating_add(p.counter)
}

/// Strict ASCII `Cookie` parser for `__Host-af_sess`; rejects 2+ cookies with `400 DUPLICATE_SESSION_COOKIE`.
pub fn parse_host_session_cookie(hdrs: &HeaderMap) -> Result<Option<String>, ProblemDetails> {
    let (mut found, mut n) = (None, 0usize);
    let bad = |_| prob("aifina.validation.invalid_payload", "non-ASCII", 400);
    for hv in hdrs.get_all(COOKIE) {
        for (k, v) in hv
            .to_str()
            .map_err(bad)?
            .split(';')
            .filter_map(|p| p.split_once('='))
        {
            if k.trim_matches([' ', '\t']) == BFF_SESSION_COOKIE_NAME {
                n += 1;
                if n >= 2 {
                    let c = "aifina.auth.duplicate_session_cookie";
                    return Err(prob(c, "DUPLICATE_SESSION_COOKIE", 400));
                }
                let val = v.trim_matches([' ', '\t']);
                if !val.is_empty() {
                    found = Some(val.to_owned());
                }
            }
        }
    }
    Ok(found)
}

pub(crate) type AuthRes<'a> = (
    BearerSession,
    Option<(EpochPair, EpochPair)>,
    Option<&'a str>,
);

pub(crate) async fn resolve_bearer_or_bff<'a>(
    st: &ApiState,
    hdrs: &'a HeaderMap,
    method: &Method,
    now: i64,
) -> Result<AuthRes<'a>, ProblemDetails> {
    let cookie = parse_host_session_cookie(hdrs)?;
    let u = |m: &str| prob("aifina.auth.unauthenticated", m, 401);
    let raw = hdr(hdrs, AUTHORIZATION.as_str());
    if let Some(auth) = raw {
        let tok =
            crate::middleware::strip_bearer_scheme(auth).ok_or_else(|| u("Bearer required"))?;
        #[cfg(any(test, feature = "test-support"))]
        if tok.matches('.').count() != 2 {
            let s = st
                .lookup_bearer_session(tok)
                .ok_or_else(|| u("unknown Bearer"))?;
            return Ok((s, None, Some(tok)));
        }
        let (s, p, f, _) = st.oidc_jwks.verify_access_token(tok, now).await?;
        return Ok((s, Some((p, f)), Some(tok)));
    }
    let Some(cid) = cookie else {
        return Err(u("missing Bearer, __Host-af_sess, or wire signature"));
    };
    let g = st.bff_sessions.0.lock().ok();
    let rec = g.and_then(|m| m.get(&cid).filter(|r| now < r.4).cloned());
    let (sess, pol, stf, csrf, _) = rec.ok_or_else(|| u("BFF expired"))?;
    if !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        let ok_o = hdr(hdrs, ORIGIN.as_str()) == Some("https://app.aifina.ru");
        let ok_c = ct_eq(hdr(hdrs, BFF_CSRF_HEADER_NAME).unwrap_or(""), &csrf);
        if !(hdr(hdrs, "Sec-Fetch-Site") == Some("same-origin") && ok_o && ok_c) {
            return Err(prob("aifina.auth.csrf_rejected", "CSRF_REJECTED", 403));
        }
    }
    Ok((sess, Some((pol, stf)), None))
}

/// Computes SHA-256 hex over RFC 8785 JCS (`serde_json_canonicalizer`) of Step-Up binding fields.
pub fn compute_stepup_binding_digest(
    action: &str,
    doc_digest: &str,
    principal: &str,
    org_id: &str,
    amount: Option<&WireMoney>,
) -> Result<String, ProblemDetails> {
    let bad = |e: serde_json::Error| prob("aifina.validation.invalid_payload", e.to_string(), 400);
    let mut obj = json!({"actionCommand": action, "documentDigest": doc_digest, "principal": principal, "orgId": org_id});
    if let Some(a) = amount {
        obj["amount"] = serde_json::to_value(a).map_err(bad)?;
    }
    let jcs = serde_json_canonicalizer::to_string(&obj).map_err(bad)?;
    Ok(hex::encode(Sha256::digest(jcs.as_bytes())))
}

/// Verifies Step-Up JWS (`max_age=0`, `acr`, JCS+`WireMoney`) and consumes `jti` in `auth_jti_seen`.
pub async fn verify_and_consume_stepup_jws(
    st: &ApiState,
    ctx: &TenantCtx,
    action: &str,
    body: &Value,
    jws: &str,
    now: i64,
) -> Result<HumanActorProof, ProblemDetails> {
    let c = match st.oidc_jwks.verify_jws::<Value>(jws, now).await {
        Ok(v) => v,
        Err(e) => {
            return Err(if e.status == 401 {
                e.with_status(403)
            } else {
                e
            });
        }
    };
    let s = |k: &str| c[k].as_str().unwrap_or("");
    let (jti, bd) = (s("jti"), s("binding_digest"));
    let (at, exp) = (
        c["auth_time"].as_i64().unwrap_or(0),
        c["exp"].as_i64().unwrap_or(0),
    );
    let (sub, org) = (ctx.actor_id.as_str(), ctx.org_id.as_str());
    let fresh =
        exp > now && at <= now.saturating_add(5) && now.saturating_sub(at) <= STEPUP_MAX_AGE;
    let acr_ok = matches!(
        s("acr"),
        "urn:axioma:acr:stepup:mfa" | "urn:axioma:acr:stepup:otp" | "aal2" | "aal3"
    );
    let bound = s("sub") == sub && s("org") == org && s("action_command") == action;
    if !(c["max_age"].as_i64() == Some(0) && acr_ok && fresh && bound && !jti.is_empty()) {
        return Err(prob("aifina.auth.step_up_required", "Step-Up invalid", 403));
    }
    let bad = |e: String| prob("aifina.validation.invalid_payload", e, 400);
    let av = body.get("amount").filter(|v| !v.is_null()).cloned();
    let amt: Option<WireMoney> = av
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| bad(e.to_string()))?;
    let dd = jcs_sha256_hex(body).map_err(|e| bad(e.to_string()))?;
    let exp_d = compute_stepup_binding_digest(action, &dd, sub, org, amt.as_ref())?;
    if !ct_eq(&exp_d, bd) {
        return Err(prob("aifina.auth.step_up_required", "digest mismatch", 403));
    }
    let cp = st
        .placement_router
        .as_ref()
        .and_then(|r| r.cp_pool().cloned());
    let claimed = if let Some(p) = cp.or_else(|| st.auth_epochs.cp_pool()) {
        let k = (jti, bd, ctx.correlation_id.as_str());
        cp_consume_stepup_jti(&p, k, (exp * 1000, now * 1000)).await?
    } else {
        st.jti_replay_store.check_and_insert(jti, now).is_ok()
    };
    if !claimed {
        return Err(prob("aifina.auth.replay_detected", "REPLAY_DETECTED", 403));
    }
    let proof = HumanActorProof {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        issued_at_epoch_seconds: at,
        max_age_seconds: STEPUP_MAX_AGE,
        proof_token: jti.to_owned(),
    };
    st.authz.register_legacy_mfa_evidence(&proof);
    Ok(proof)
}

fn cookie_resp(st: StatusCode, body: &Value, val: &str) -> Response<Body> {
    let mut r = jcs_json_response(st, body, &[]);
    let s = format!("{BFF_SESSION_COOKIE_NAME}={val}; Secure; HttpOnly; SameSite=Lax; Path=/");
    let _ = HeaderValue::from_str(&s).map(|hv| r.headers_mut().insert(SET_COOKIE, hv));
    r
}

pub(crate) async fn handle_bff_create_session(
    State(st): State<Arc<ApiState>>,
    hdrs: HeaderMap,
) -> Response<Body> {
    let f = async {
        let _ = parse_host_session_cookie(&hdrs)?;
        let now = current_epoch_secs(&st);
        let raw =
            hdr(&hdrs, AUTHORIZATION.as_str()).and_then(crate::middleware::strip_bearer_scheme);
        let tok = raw.ok_or_else(|| prob("aifina.auth.unauthenticated", "missing Bearer", 401))?;
        let (sess, pol, stf, t_exp) = st.oidc_jwks.verify_access_token(tok, now).await?;
        st.auth_epochs
            .verify_epoch("policy", sess.org_id.as_str(), pol)
            .await?;
        st.auth_epochs
            .verify_epoch("staff", sess.actor_id.as_str(), stf)
            .await?;
        let exp = t_exp.min(now.saturating_add(BFF_TTL));
        let mut rnd = [0u8; 64];
        getrandom::fill(&mut rnd).map_err(u503)?;
        let (cid, csrf) = (B64.encode(&rnd[..32]), B64.encode(&rnd[32..]));
        if let Ok(mut g) = st.bff_sessions.0.lock() {
            g.insert(cid.clone(), (sess.clone(), pol, stf, csrf.clone(), exp));
        }
        let body = json!({"sessionId": sess.session_id.as_str(), "csrfToken": csrf, "expiresAtEpochSeconds": exp});
        Ok::<_, ProblemDetails>(cookie_resp(StatusCode::CREATED, &body, &cid))
    };
    f.await.unwrap_or_else(|p| jcs_problem_response(&p))
}

pub(crate) async fn handle_bff_logout(
    State(st): State<Arc<ApiState>>,
    hdrs: HeaderMap,
) -> Response<Body> {
    if let Ok(Some(cid)) = parse_host_session_cookie(&hdrs)
        && let Ok(mut g) = st.bff_sessions.0.lock()
    {
        g.remove(&cid);
    }
    cookie_resp(StatusCode::OK, &json!({"loggedOut": true}), "; Max-Age=0")
}
