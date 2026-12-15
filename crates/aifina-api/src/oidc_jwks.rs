//! OIDC Ed25519 JWKS verifier (`ArcSwap<JwksKeyRing>`): unknown `kty` skip, strict `EdDSA`,
//! single-flight refresh (`503` fail-closed) & unknown-`kid` rate-limit shield.
use crate::router::BearerSession;
use aifina_core::{ActorId, ActorKind, OrgId, ProblemDetails, SessionId, TenantId};
use aifina_store_pg::EpochPair;
use arc_swap::ArcSwap;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::Mutex as AsyncMutex;
/// Boxed future returned by [`JwksFetcher`].
pub type JwksFuture<'a> = Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;
/// Pluggable JWKS JSON source (HTTP endpoint or deterministic test fixture).
pub trait JwksFetcher: Send + Sync {
    /// Fetches raw RFC 7517 JWKS JSON (`{"keys":[...]}`).
    fn fetch_jwks_json(&self) -> JwksFuture<'_>;
}
/// Immutable Ed25519 verifying key ring swapped atomically via `ArcSwap`.
#[derive(Debug, Clone, Default)]
pub struct JwksKeyRing(HashMap<String, VerifyingKey>);
impl JwksKeyRing {
    /// Inserts an Ed25519 verifying key directly.
    pub fn insert(&mut self, kid: impl Into<String>, key: VerifyingKey) {
        self.0.insert(kid.into(), key);
    }
    /// Parses RFC 7517 JWKS JSON, keeping `OKP`/`Ed25519` keys and skipping unknown `kty`/`crv`.
    pub fn from_jwks_json(raw: &str) -> Result<Self, ProblemDetails> {
        let doc: Value = serde_json::from_str(raw).map_err(|e| err503(e.to_string()))?;
        let arr = doc["keys"]
            .as_array()
            .ok_or_else(|| err503("missing keys".into()))?;
        let mut keys = HashMap::new();
        for e in arr {
            let s = |k| e.get(k).and_then(Value::as_str);
            if s("kty") == Some("OKP")
                && s("crv") == Some("Ed25519")
                && s("alg").is_none_or(|a| a == "EdDSA")
                && s("use").is_none_or(|u| u == "sig")
                && let (Some(k), Some(x)) = (s("kid"), s("x"))
                && let Ok(b) = B64.decode(x)
                && let Ok(raw_k) = <[u8; 32]>::try_from(b.as_slice())
                && let Ok(vk) = VerifyingKey::from_bytes(&raw_k)
            {
                keys.insert(k.to_owned(), vk);
            }
        }
        Ok(Self(keys))
    }
    /// Returns active Ed25519 key count.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }
    /// Returns `true` when the key ring has no active Ed25519 keys.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
/// Lock-free Ed25519 JWKS verifier (`ArcSwap`) with single-flight refresh & unknown-`kid` shield.
#[derive(Default)]
pub struct Ed25519JwksVerifier {
    ring: ArcSwap<JwksKeyRing>,
    fetcher: Option<Arc<dyn JwksFetcher>>,
    lock: AsyncMutex<()>,
    lim: Mutex<(HashMap<String, i64>, VecDeque<i64>)>,
    refreshes: AtomicU64,
    iss: Option<String>,
    aud: Option<String>,
}
fn err401(m: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.unauthenticated", m)
}
fn err503(m: String) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.upstream_unavailable", m).with_status(503)
}
impl Ed25519JwksVerifier {
    /// Creates a verifier seeded with `ring` and optional `fetcher`.
    #[must_use]
    pub fn new(ring: JwksKeyRing, fetcher: Option<Arc<dyn JwksFetcher>>) -> Self {
        Self {
            ring: ArcSwap::from_pointee(ring),
            fetcher,
            ..Self::default()
        }
    }
    /// Configures expected `iss` and `aud` claims.
    #[must_use]
    pub fn with_issuer_audience(mut self, iss: Option<String>, aud: Option<String>) -> Self {
        (self.iss, self.aud) = (iss, aud);
        self
    }
    /// Returns total upstream JWKS refresh attempts performed.
    #[must_use]
    pub fn refresh_attempts(&self) -> u64 {
        self.refreshes.load(Ordering::Acquire)
    }
    /// Verifies a compact `EdDSA` JWS (`header.payload.sig`).
    pub async fn verify_jws<T: DeserializeOwned>(
        &self,
        jws: &str,
        now: i64,
    ) -> Result<T, ProblemDetails> {
        let segs: Vec<&str> = jws.split('.').collect();
        let [h, p, s] = segs.as_slice() else {
            return Err(err401("malformed JWS"));
        };
        let hb = B64.decode(h).map_err(|_| err401("hdr"))?;
        let hdr: Value = serde_json::from_slice(&hb).map_err(|_| err401("hdr"))?;
        let kid = hdr["kid"].as_str().map(str::trim).unwrap_or_default();
        if hdr["alg"] != "EdDSA" || kid.is_empty() {
            return Err(err401("EdDSA only"));
        }
        let vk = self.resolve_key(kid, now).await?;
        let sig: [u8; 64] = B64
            .decode(s)
            .map_err(|_| err401("sig"))?
            .try_into()
            .map_err(|_| err401("sig"))?;
        vk.verify_strict(format!("{h}.{p}").as_bytes(), &Signature::from_bytes(&sig))
            .map_err(|_| err401("sig"))?;
        let pb = B64.decode(p).map_err(|_| err401("payload"))?;
        serde_json::from_slice(&pb).map_err(|_| err401("claims"))
    }
    /// Verifies an OIDC `at+jwt` access token and maps it to `(BearerSession, pol, stf, exp)`.
    pub async fn verify_access_token(
        &self,
        jws: &str,
        now: i64,
    ) -> Result<(BearerSession, EpochPair, EpochPair, i64), ProblemDetails> {
        let c: Value = self.verify_jws(jws, now).await?;
        let exp = c["exp"].as_i64().unwrap_or(0);
        if now >= exp || c["nbf"].as_i64().is_some_and(|n| now < n.saturating_sub(5)) {
            return Err(err401("exp"));
        }
        if self.iss.as_deref().is_some_and(|i| c["iss"] != i)
            || self.aud.as_deref().is_some_and(|a| c["aud"] != a)
        {
            return Err(err401("iss/aud"));
        }
        let u = |k: &str| c[k].as_u64().unwrap_or(1);
        let s = |k: &str| c[k].as_str().unwrap_or("");
        let pol = EpochPair::new(u("policy_epoch_gen"), u("policy_epoch"));
        let stf = EpochPair::new(u("staff_epoch_gen"), u("staff_epoch"));
        let actor_kind = match c["actor_kind"].as_str() {
            Some("ai") => ActorKind::Ai,
            Some("service") => ActorKind::Service,
            _ => ActorKind::Human,
        };
        let sess = BearerSession {
            tenant_id: TenantId::parse(s("ten")).map_err(|_| err401("ten"))?,
            org_id: OrgId::parse(s("org")).map_err(|_| err401("org"))?,
            actor_id: ActorId::parse(s("sub")).map_err(|_| err401("sub"))?,
            actor_kind,
            session_id: SessionId::parse(s("sid")).map_err(|_| err401("sid"))?,
            active_role_id: s("role").to_owned(),
            policy_epoch: pol.counter,
            staff_epoch: stf.counter,
            visible_direction_ids: s("visible_direction_ids").to_owned(),
            read_sensitive: c["read_sensitive"].as_bool().unwrap_or(false),
        };
        Ok((sess, pol, stf, exp))
    }
    async fn resolve_key(&self, kid: &str, now: i64) -> Result<VerifyingKey, ProblemDetails> {
        if let Some(&vk) = self.ring.load().0.get(kid) {
            return Ok(vk);
        }
        let Some(ref f) = self.fetcher else {
            return Err(err401("unknown kid"));
        };
        let _g = self.lock.lock().await;
        if let Some(&vk) = self.ring.load().0.get(kid) {
            return Ok(vk);
        }
        let ok = self.lim.lock().is_ok_and(|mut g| {
            while g.1.front().is_some_and(|&t| now.saturating_sub(t) >= 60) {
                g.1.pop_front();
            }
            g.0.retain(|_, t| now.saturating_sub(*t) < 60);
            if g.1.len() >= 5 || g.0.get(kid).is_some_and(|&t| now - t < 10) {
                return false;
            }
            g.0.insert(kid.to_owned(), now);
            g.1.push_back(now);
            true
        });
        if !ok {
            return Err(err401("rate-limited"));
        }
        self.refreshes.fetch_add(1, Ordering::AcqRel);
        let ring = JwksKeyRing::from_jwks_json(&f.fetch_jwks_json().await.map_err(err503)?)?;
        let found = ring.0.get(kid).copied();
        self.ring.store(Arc::new(ring));
        found.ok_or_else(|| err401("unknown kid"))
    }
}
/// Signs a compact `EdDSA` JWS (`header.payload.sig`).
pub fn sign_ed25519_jws<T: Serialize>(
    kid: &str,
    typ: Option<&str>,
    claims: &T,
    sk: &SigningKey,
) -> Result<String, ProblemDetails> {
    let bad = |e: serde_json::Error| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
    };
    let h = serde_json_canonicalizer::to_vec(
        &serde_json::json!({"alg": "EdDSA", "kid": kid, "typ": typ}),
    )
    .map_err(bad)?;
    let p = serde_json_canonicalizer::to_vec(claims).map_err(bad)?;
    let inp = format!("{}.{}", B64.encode(h), B64.encode(p));
    let sig = B64.encode(sk.sign(inp.as_bytes()).to_bytes());
    Ok(format!("{inp}.{sig}"))
}
