//! OIDC Ed25519 JWKS verifier (`ArcSwap<JwksKeyRing>`), HTTP fetcher, single-flight refresh.
use crate::router::BearerSession;
use aifina_core::{ActorId, ActorKind, OrgId, ProblemDetails as P, SessionId, TenantId};
use aifina_store_pg::EpochPair as Ep;
use arc_swap::ArcSwap;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ed25519_dalek::{Signature, Signer, SigningKey as Sk, VerifyingKey as Vk};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::sync::Mutex as AsyncMutex;

/// Immutable Ed25519 verifying key ring swapped atomically via `ArcSwap`.
#[derive(Debug, Clone, Default)]
pub struct JwksKeyRing(pub HashMap<String, Vk>);
impl JwksKeyRing {
    /// Parses RFC 7517 JWKS JSON, keeping `OKP`/`Ed25519` keys and skipping unknown `kty`/`crv`.
    pub fn from_jwks_json(raw: &str) -> Result<Self, P> {
        let doc: Value = serde_json::from_str(raw).map_err(e503)?;
        let arr = doc["keys"].as_array().ok_or_else(|| e503("keys"))?;
        let parse = |e: &Value| {
            let s = |k| e.get(k).and_then(Value::as_str);
            let ok = s("kty") == Some("OKP") && s("crv") == Some("Ed25519");
            let ok2 = s("alg").is_none_or(|a| a == "EdDSA") && s("use").is_none_or(|u| u == "sig");
            let (k, x) = (ok && ok2).then(|| s("kid").zip(s("x")))??;
            let rk: [u8; 32] = B64.decode(x).ok()?.try_into().ok()?;
            Some((k.to_owned(), Vk::from_bytes(&rk).ok()?))
        };
        Ok(Self(arr.iter().filter_map(parse).collect()))
    }
}
/// Lock-free Ed25519 JWKS verifier (`ArcSwap`) with single-flight refresh & rate-limit shield.
#[derive(Default)]
pub struct Ed25519JwksVerifier {
    ring: ArcSwap<JwksKeyRing>,
    http: Option<(String, reqwest::Client)>,
    lock: AsyncMutex<()>,
    lim: Mutex<(HashMap<String, i64>, VecDeque<i64>)>,
    iss: Option<String>,
    aud: Option<String>,
}
fn e401(m: &str) -> P {
    P::from_code("aifina.auth.unauthenticated", m)
}
fn e503(m: impl ToString) -> P {
    P::from_code("aifina.infra.upstream_unavailable", m.to_string()).with_status(503)
}
type TokOut = (BearerSession, Ep, Ep, i64);
impl Ed25519JwksVerifier {
    /// Builds a production verifier from [`crate::OidcServerConfig`].
    pub fn from_config(cfg: crate::OidcServerConfig) -> Result<Self, P> {
        let r = cfg.jwks_json.as_deref().map(JwksKeyRing::from_jwks_json);
        let mut s = Self {
            iss: cfg.issuer,
            aud: cfg.audience,
            ..Self::default()
        };
        s.ring.store(Arc::new(r.transpose()?.unwrap_or_default()));
        if let Some(u) = cfg.jwks_url {
            let p = reqwest::redirect::Policy::none();
            let cli = reqwest::Client::builder().no_proxy().redirect(p);
            let cli = cli.timeout(std::time::Duration::from_secs(5)).build();
            s.http = Some((u, cli.map_err(e503)?));
        }
        Ok(s)
    }
    /// Atomically registers an additional trusted Ed25519 verifying key in the active ring.
    pub fn register_verifying_key(&self, kid: impl Into<String>, key: Vk) {
        let mut next = (**self.ring.load()).clone();
        next.0.insert(kid.into(), key);
        self.ring.store(Arc::new(next));
    }
    /// Verifies a compact `EdDSA` JWS (`header.payload.sig`).
    pub async fn verify_jws<T: DeserializeOwned>(&self, jws: &str, now: i64) -> Result<T, P> {
        let segs: Vec<&str> = jws.split('.').collect();
        let [h, p, s] = segs.as_slice() else {
            return Err(e401("JWS"));
        };
        let b64 = |v: &str| B64.decode(v).map_err(|_| e401("b64"));
        let hdr: Value = serde_json::from_slice(&b64(h)?).map_err(|_| e401("hdr"))?;
        let kid = hdr["kid"].as_str().map(str::trim).unwrap_or_default();
        (hdr["alg"] == "EdDSA" && !kid.is_empty())
            .then_some(())
            .ok_or_else(|| e401("EdDSA"))?;
        let vk = self.resolve_key(kid, now).await?;
        let sig = Signature::from_bytes(&b64(s)?.try_into().map_err(|_| e401("sig"))?);
        let msg = format!("{h}.{p}");
        vk.verify_strict(msg.as_bytes(), &sig)
            .map_err(|_| e401("sig"))?;
        serde_json::from_slice(&b64(p)?).map_err(|_| e401("claims"))
    }
    /// Verifies an OIDC `at+jwt` access token and maps it to `(BearerSession, pol, stf, exp)`.
    pub async fn verify_access_token(&self, jws: &str, now: i64) -> Result<TokOut, P> {
        let c: Value = self.verify_jws(jws, now).await?;
        let exp = c["exp"].as_i64().unwrap_or(0);
        let ok_t = now < exp && !c["nbf"].as_i64().is_some_and(|n| now < n - 5);
        let ok_i = self.iss.as_deref().is_none_or(|i| c["iss"] == i);
        let ok_a = self.aud.as_deref().is_none_or(|a| c["aud"] == a);
        (ok_t && ok_i && ok_a)
            .then_some(())
            .ok_or_else(|| e401("claims"))?;
        let u = |k: &str| c[k].as_u64().unwrap_or(1);
        let s = |k: &str| c[k].as_str().unwrap_or("");
        let pol = Ep::new(u("policy_epoch_gen"), u("policy_epoch"));
        let stf = Ep::new(u("staff_epoch_gen"), u("staff_epoch"));
        let actor_kind = match s("actor_kind") {
            "ai" => ActorKind::Ai,
            "service" => ActorKind::Service,
            _ => ActorKind::Human,
        };
        let sess = BearerSession {
            tenant_id: TenantId::parse(s("ten")).map_err(|_| e401("ten"))?,
            org_id: OrgId::parse(s("org")).map_err(|_| e401("org"))?,
            actor_id: ActorId::parse(s("sub")).map_err(|_| e401("sub"))?,
            actor_kind,
            session_id: SessionId::parse(s("sid")).map_err(|_| e401("sid"))?,
            active_role_id: s("role").into(),
            policy_epoch: pol.counter,
            staff_epoch: stf.counter,
            visible_direction_ids: s("visible_direction_ids").into(),
            read_sensitive: c["read_sensitive"].as_bool().unwrap_or(false),
        };
        Ok((sess, pol, stf, exp))
    }
    async fn resolve_key(&self, kid: &str, now: i64) -> Result<Vk, P> {
        if let Some(&vk) = self.ring.load().0.get(kid) {
            return Ok(vk);
        }
        let Some((ref url, ref cli)) = self.http else {
            return Err(e401("kid"));
        };
        let _g = self.lock.lock().await;
        if let Some(&vk) = self.ring.load().0.get(kid) {
            return Ok(vk);
        }
        let ok = self.lim.lock().is_ok_and(|mut g| {
            g.1.retain(|&t| now - t < 60);
            g.0.retain(|_, t| now - *t < 60);
            let hit = g.1.len() < 5 && !g.0.get(kid).is_some_and(|&t| now - t < 10);
            if hit {
                g.0.insert(kid.to_owned(), now);
                g.1.push_back(now);
            }
            hit
        });
        ok.then_some(()).ok_or_else(|| e401("rate-limited"))?;
        let r = cli.get(url).send().await.map_err(e503)?;
        if !r.status().is_success() {
            return Err(e503(r.status().as_u16()));
        }
        let ring = JwksKeyRing::from_jwks_json(&r.text().await.map_err(e503)?)?;
        let found = ring.0.get(kid).copied();
        self.ring.store(Arc::new(ring));
        found.ok_or_else(|| e401("unknown kid"))
    }
}
/// Signs a compact `EdDSA` JWS (`header.payload.sig`).
pub fn sign_ed25519_jws<T: Serialize>(
    k: &str,
    t: Option<&str>,
    c: &T,
    s: &Sk,
) -> Result<String, P> {
    let bad =
        |e: serde_json::Error| P::from_code("aifina.validation.invalid_payload", e.to_string());
    let hv = json!({"alg":"EdDSA","kid":k,"typ":t});
    let h = serde_json_canonicalizer::to_vec(&hv).map_err(bad)?;
    let p = serde_json_canonicalizer::to_vec(c).map_err(bad)?;
    let inp = format!("{}.{}", B64.encode(h), B64.encode(p));
    let sig = B64.encode(s.sign(inp.as_bytes()).to_bytes());
    Ok(format!("{inp}.{sig}"))
}
/// Signs an OIDC `at+jwt` access token for `s` using `sk` under `kid`.
pub fn sign_session_jwt(
    k: &str,
    sk: &Sk,
    s: &BearerSession,
    p: Ep,
    f: Ep,
    exp: i64,
) -> Result<String, P> {
    let ak = match s.actor_kind {
        ActorKind::Ai => "ai",
        ActorKind::Service => "service",
        ActorKind::Human => "human",
    };
    let cl = json!({"sub":s.actor_id.as_str(),"ten":s.tenant_id.as_str(),"org":s.org_id.as_str(),"sid":s.session_id.as_str(),"role":s.active_role_id,"actor_kind":ak,"policy_epoch_gen":p.generation,"policy_epoch":p.counter,"staff_epoch_gen":f.generation,"staff_epoch":f.counter,"visible_direction_ids":s.visible_direction_ids,"read_sensitive":s.read_sensitive,"exp":exp});
    sign_ed25519_jws(k, Some("at+jwt"), &cl, sk)
}
