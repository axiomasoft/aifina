//! Test-only Ed25519 JWT signer & alias middleware (0 `bearer_sessions`).
use aifina_api::{ApiState, BearerSession, build_router, sign_session_jwt};
use aifina_store_pg::EpochPair as Ep;
use axum::http::{HeaderValue, header::AUTHORIZATION};
use axum::{Router, extract::Request, middleware::Next};
use ed25519_dalek::SigningKey;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

type Map = Arc<Mutex<HashMap<String, (String, BearerSession)>>>;
fn bucket(st: &ApiState) -> Map {
    static R: OnceLock<Mutex<HashMap<usize, Map>>> = OnceLock::new();
    let mut g = R
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    Arc::clone(g.entry(Arc::as_ptr(&st.ws_hub) as usize).or_default())
}
pub(crate) struct Reg<'a>(&'a ApiState);
impl Reg<'_> {
    pub(crate) fn reg(self, alias: impl Into<String>, s: BearerSession) -> String {
        let sk = SigningKey::from_bytes(&[0x5A; 32]);
        self.0
            .oidc_jwks
            .register_verifying_key("test-oidc-k1", sk.verifying_key());
        let _ = self.0.authz.with_lock(|a| {
            a.staff_epochs
                .entry(s.actor_id.to_string())
                .or_insert(s.staff_epoch);
            Ok(())
        });
        let (p, f) = (Ep::new(1, s.policy_epoch), Ep::new(1, s.staff_epoch));
        let j = sign_session_jwt("test-oidc-k1", &sk, &s, p, f, 4_102_444_800).unwrap_or_default();
        let _ = bucket(self.0)
            .lock()
            .map(|mut g| g.insert(alias.into(), (j.clone(), s)));
        j
    }
}
pub(crate) fn on(st: &ApiState) -> Reg<'_> {
    Reg(st)
}
pub(crate) fn lookup(st: &ApiState, alias: &str) -> Option<BearerSession> {
    let mut s = bucket(st).lock().ok()?.get(alias).map(|v| v.1.clone())?;
    if let Some((r, rs)) = st.session_active_persona(&s.session_id) {
        (s.active_role_id, s.read_sensitive) = (r, rs);
    }
    Some(s)
}
pub(crate) fn router(st: Arc<ApiState>) -> Router {
    let (_k, map) = ((lookup, on), bucket(&st));
    build_router(st).layer(axum::middleware::from_fn(move |mut r: Request, n: Next| {
        let map = Arc::clone(&map);
        async move {
            let h = r.headers().get(AUTHORIZATION).and_then(|v| v.to_str().ok());
            if let Some((s, t)) = h.and_then(|x| x.split_once(' '))
                && s.eq_ignore_ascii_case("Bearer")
                && let Some((j, _)) = map.lock().ok().and_then(|g| g.get(t).cloned())
                && let Ok(hv) = HeaderValue::from_str(&format!("Bearer {j}"))
            {
                r.headers_mut().insert(AUTHORIZATION, hv);
            }
            n.run(r).await
        }
    }))
}
