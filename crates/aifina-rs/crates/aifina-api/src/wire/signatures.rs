use super::*;

/// Protected JWS header for `X-Flex-Sibling-Token` (`S03.02 §3.1`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiblingJwsHeader {
    /// Strictly `"EdDSA"`.
    pub alg: String,
    /// Strictly `"Ed25519"`.
    pub crv: String,
    /// Signing key identifier.
    pub kid: String,
    /// Strictly `"axioma.sibling+jwt"`.
    pub typ: String,
}

/// Claims payload inside `X-Flex-Sibling-Token` (`TTL <= 45s`, `±5s` clock skew).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiblingJwsClaims {
    /// Issuer: strictly `"urn:axioma:flexcrm"`.
    pub iss: String,
    /// Audience: strictly `"urn:axioma:aifina"`.
    pub aud: String,
    /// Single-use replay-protected token ID (`60s` window).
    pub jti: String,
    /// Issued-at Unix epoch seconds.
    pub iat: i64,
    /// Expiration Unix epoch seconds (`exp - iat <= 45`).
    pub exp: i64,
    /// Target tenant/account ID.
    pub account_id: String,
    /// Target organization/company ID.
    pub company_id: String,
    /// Authenticated subject/actor ID.
    pub subject_id: String,
    /// Active role ID (`|active_persona| == 1`).
    pub active_role_id: String,
    /// FlexCRM policy epoch.
    pub crm_policy_epoch: u64,
    /// Expected AiFina policy epoch (mismatch -> `409 aifina.auth.policy_epoch_stale`).
    pub aifina_policy_epoch: u64,
    /// Actor kind (`"human"`, `"ai"`, `"service"`).
    pub actor_kind: String,
}

/// Thread-safe `JtiReplayStore` enforcing single-use `jti` within a 60-second window.
#[derive(Debug, Default)]
pub struct JtiReplayStore {
    seen: Mutex<HashMap<String, i64>>,
}

impl JtiReplayStore {
    /// Replay retention window in seconds (`60s`).
    pub const WINDOW_SECONDS: i64 = 60;

    /// Records `jti` if unseen within the active 60-second window; returns `Err` on replay.
    pub fn check_and_insert(&self, jti: &str, now_epoch_secs: i64) -> Result<(), ProblemDetails> {
        self.check_and_insert_within(jti, now_epoch_secs, Self::WINDOW_SECONDS)
            .map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.auth.unauthenticated",
                    format!("X-Flex-Sibling-Token jti `{jti}` replayed within 60s window"),
                )
            })
    }

    /// Records `key` for `window_secs` seconds; returns `Err` when it is already recorded.
    ///
    /// Shared by every single-use credential (sibling `jti`, wire-signature nonces). Callers
    /// must pick a window that covers the whole interval in which the credential still verifies.
    pub fn check_and_insert_within(
        &self,
        key: &str,
        now_epoch_secs: i64,
        window_secs: i64,
    ) -> Result<(), ProblemDetails> {
        let mut guard = self.seen.lock().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "JTI replay store poisoned",
            )
        })?;
        guard.retain(|_, &mut expires_at| expires_at > now_epoch_secs);
        if guard.contains_key(key) {
            return Err(ProblemDetails::from_code(
                "aifina.auth.unauthenticated",
                "single-use credential replayed within its validity window",
            ));
        }
        guard.insert(key.to_owned(), now_epoch_secs.saturating_add(window_secs));
        Ok(())
    }
}

/// Verified identity & claims extracted from a signed `X-Flex-Sibling-Token` Ed25519 JWS.
#[derive(Debug, Clone)]
pub struct VerifiedSiblingIdentity {
    /// Strictly parsed tenant ID (`ten_...`).
    pub tenant_id: TenantId,
    /// Strictly parsed organization ID (`org_...`).
    pub org_id: OrgId,
    /// Strictly parsed actor ID (`usr_...`).
    pub actor_id: ActorId,
    /// Verified actor classification (`Human`, `Ai`, `Service`).
    pub actor_kind: ActorKind,
    /// Original verified JWS claims payload.
    pub claims: SiblingJwsClaims,
}

/// Verifies an `X-Flex-Sibling-Token` Ed25519 JWS (`TTL <= 45s`, `±5s` clock skew, anti-replay `60s`,
/// strict identity claim parsing with zero fallback defaults, and per-organization `aifina_policy_epoch`
/// check -> `409`).
pub fn verify_flex_sibling_token(
    compact_jws: &str,
    verifying_keys: &HashMap<String, VerifyingKey>,
    replay_store: &JtiReplayStore,
    policy_epoch_for_org: impl FnOnce(&OrgId) -> u64,
    now_epoch_secs: i64,
) -> Result<VerifiedSiblingIdentity, ProblemDetails> {
    let parts: Vec<&str> = compact_jws.split('.').collect();
    if parts.len() != 3 {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "X-Flex-Sibling-Token must be compact 3-part JWS",
        ));
    }
    let header_bytes = URL_SAFE_NO_PAD.decode(parts[0]).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "invalid JWS header base64url",
        )
    })?;
    let payload_bytes = URL_SAFE_NO_PAD.decode(parts[1]).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "invalid JWS payload base64url",
        )
    })?;
    let sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "invalid JWS signature base64url",
        )
    })?;

    let header: SiblingJwsHeader = serde_json::from_slice(&header_bytes).map_err(|_| {
        ProblemDetails::from_code("aifina.auth.unauthenticated", "malformed JWS header JSON")
    })?;
    if header.alg != "EdDSA" || header.crv != "Ed25519" || header.typ != "axioma.sibling+jwt" {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "unsupported JWS alg/crv/typ in X-Flex-Sibling-Token",
        ));
    }
    let Some(vk) = verifying_keys.get(&header.kid) else {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            format!("unknown sibling signing kid `{}`", header.kid),
        ));
    };
    let sig_arr: [u8; 64] = sig_bytes.as_slice().try_into().map_err(|_| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "invalid Ed25519 signature length",
        )
    })?;
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let sig = Signature::from_bytes(&sig_arr);
    vk.verify_strict(signing_input.as_bytes(), &sig)
        .map_err(|_| {
            ProblemDetails::from_code(
                "aifina.auth.unauthenticated",
                "X-Flex-Sibling-Token Ed25519 signature verification failed",
            )
        })?;

    let claims: SiblingJwsClaims = serde_json::from_slice(&payload_bytes).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "malformed sibling JWS claims",
        )
    })?;
    if claims.iss != "urn:axioma:flexcrm" || claims.aud != "urn:axioma:aifina" {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "invalid iss/aud in X-Flex-Sibling-Token",
        ));
    }
    let ttl = claims.exp.saturating_sub(claims.iat);
    if ttl <= 0 || ttl > 45 {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            format!("X-Flex-Sibling-Token TTL {ttl}s violates strict <= 45s cap"),
        ));
    }
    // Enforce ±5s clock skew tolerance around [iat, exp].
    // Saturating: a signed token with `exp` near `i64::MAX` must be rejected, not overflow-panic.
    if now_epoch_secs < claims.iat.saturating_sub(5)
        || now_epoch_secs > claims.exp.saturating_add(5)
    {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "X-Flex-Sibling-Token expired or not yet valid (outside ±5s skew)",
        ));
    }
    if claims.jti.trim().is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "X-Flex-Sibling-Token missing jti",
        ));
    }
    if claims.active_role_id.trim().is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "PersonaContext violation: |active_persona| must equal 1",
        ));
    }

    // Strictly parse all signed identity claims BEFORE policy-epoch evaluation (zero default substitution!).
    let tenant_id = TenantId::parse(&claims.account_id).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            format!("invalid account_id in X-Flex-Sibling-Token: {e}"),
        )
    })?;
    let org_id = OrgId::parse(&claims.company_id).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            format!("invalid company_id in X-Flex-Sibling-Token: {e}"),
        )
    })?;
    let actor_id = ActorId::parse(&claims.subject_id).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            format!("invalid subject_id in X-Flex-Sibling-Token: {e}"),
        )
    })?;
    let actor_kind = match claims.actor_kind.as_str() {
        "human" => ActorKind::Human,
        "ai" => ActorKind::Ai,
        "service" => ActorKind::Service,
        _ => {
            return Err(ProblemDetails::from_code(
                "aifina.auth.unauthenticated",
                "invalid actor_kind in X-Flex-Sibling-Token",
            ));
        }
    };

    replay_store.check_and_insert(&claims.jti, now_epoch_secs)?;

    // Check `aifina_policy_epoch` strictly against the CLAIMED organization's active epoch!
    let current_policy_epoch = policy_epoch_for_org(&org_id);
    if claims.aifina_policy_epoch != current_policy_epoch {
        return Err(ProblemDetails::from_code(
            "aifina.auth.policy_epoch_stale",
            format!(
                "sibling token aifina_policy_epoch {} != active {} for org `{}`",
                claims.aifina_policy_epoch, current_policy_epoch, org_id
            ),
        ));
    }

    Ok(VerifiedSiblingIdentity {
        tenant_id,
        org_id,
        actor_id,
        actor_kind,
        claims,
    })
}

/// Maximum accepted distance between a wire signature timestamp and the server clock.
pub const WIRE_SIGNATURE_MAX_SKEW_SECS: i64 = 30;
/// A nonce stays recorded long enough to cover every instant at which its signature still
/// verifies: first use at `t` with `ts = t + skew` remains valid until `t + 2 * skew`.
const WIRE_NONCE_WINDOW_SECS: i64 = 2 * WIRE_SIGNATURE_MAX_SKEW_SECS + 1;
const WIRE_SIGNATURE_DOMAIN: &str = "AXIOMA-WIRE-V1";
const WIRE_NONCE_LEN: std::ops::RangeInclusive<usize> = 16..=64;

/// The exact byte string covered by `X-Axioma-Wire-Signature`. This is the only place that
/// defines it, for both signing and verification.
///
/// Layout (`\n` separated): domain tag, upper-case HTTP method, request target (path plus
/// `?query` when present), Unix timestamp in seconds, nonce, then the RFC 8785 JCS body.
#[derive(Debug, Clone, Copy)]
pub struct WireSignatureInput<'a> {
    /// HTTP method, case-insensitive.
    pub method: &'a str,
    /// Request path, followed by `?query` when the request has one.
    pub target: &'a str,
    /// Signing time, Unix epoch seconds.
    pub timestamp_secs: i64,
    /// Single-use request nonce (16..=64 chars of `A-Za-z0-9_-`).
    pub nonce: &'a str,
    /// RFC 8785 JCS bytes of the body (`null` for an empty body).
    pub jcs_body: &'a [u8],
}

impl WireSignatureInput<'_> {
    /// Bytes that are signed and verified.
    #[must_use]
    pub fn signing_bytes(&self) -> Vec<u8> {
        let mut out = format!(
            "{WIRE_SIGNATURE_DOMAIN}\n{}\n{}\n{}\n{}\n",
            self.method.to_ascii_uppercase(),
            self.target,
            self.timestamp_secs,
            self.nonce
        )
        .into_bytes();
        out.extend_from_slice(self.jcs_body);
        out
    }

    /// Builds the `X-Axioma-Wire-Signature` header value signed by `key`.
    #[must_use]
    pub fn header_value(&self, kid: &str, key: &ed25519_dalek::SigningKey) -> String {
        use ed25519_dalek::Signer as _;
        let sig = key.sign(&self.signing_bytes());
        format!(
            "ed25519;kid={kid};ts={};nonce={};sig={}",
            self.timestamp_secs,
            self.nonce,
            URL_SAFE_NO_PAD.encode(sig.to_bytes())
        )
    }
}

fn is_valid_wire_nonce(nonce: &str) -> bool {
    WIRE_NONCE_LEN.contains(&nonce.len())
        && nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn wire_unauthenticated(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.unauthenticated", detail)
}

/// Verifies `X-Axioma-Wire-Signature: ed25519;kid=<id>;ts=<unix>;nonce=<id>;sig=<b64url>`.
///
/// The signature covers [`WireSignatureInput`]: method, request target, timestamp, nonce and the
/// RFC 8785 JCS body (`S03.02 §1`). `ts` must be within [`WIRE_SIGNATURE_MAX_SKEW_SECS`] of
/// `now_epoch_secs`, and each `(kid, nonce)` is accepted once within the replay window.
pub fn verify_axioma_wire_signature(
    headers: &HeaderMap,
    method: &str,
    target: &str,
    raw_body: &[u8],
    verifying_keys: &HashMap<String, VerifyingKey>,
    replay_store: &JtiReplayStore,
    now_epoch_secs: i64,
) -> Result<String, ProblemDetails> {
    let header_val = headers
        .get("X-Axioma-Wire-Signature")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| wire_unauthenticated("missing X-Axioma-Wire-Signature header"))?;

    let mut scheme = false;
    let (mut kid, mut ts_raw, mut nonce, mut sig_b64) = ("", "", "", "");
    for part in header_val.split(';') {
        let p = part.trim();
        let slot = if p == "ed25519" {
            if scheme {
                return Err(wire_unauthenticated(
                    "duplicate field in X-Axioma-Wire-Signature",
                ));
            }
            scheme = true;
            continue;
        } else if let Some(v) = p.strip_prefix("kid=") {
            (&mut kid, v)
        } else if let Some(v) = p.strip_prefix("ts=") {
            (&mut ts_raw, v)
        } else if let Some(v) = p.strip_prefix("nonce=") {
            (&mut nonce, v)
        } else if let Some(v) = p.strip_prefix("sig=") {
            (&mut sig_b64, v)
        } else {
            continue;
        };
        if !slot.0.is_empty() {
            return Err(wire_unauthenticated(
                "duplicate field in X-Axioma-Wire-Signature",
            ));
        }
        *slot.0 = slot.1;
    }
    let timestamp_secs = ts_raw.parse::<i64>().ok();
    let (true, Some(timestamp_secs), false, false) =
        (scheme, timestamp_secs, kid.is_empty(), sig_b64.is_empty())
    else {
        return Err(wire_unauthenticated(
            "malformed X-Axioma-Wire-Signature (expected ed25519;kid=...;ts=...;nonce=...;sig=...)",
        ));
    };
    if !is_valid_wire_nonce(nonce) {
        return Err(wire_unauthenticated(
            "X-Axioma-Wire-Signature nonce must be 16..=64 characters of A-Za-z0-9_-",
        ));
    }
    let Some(vk) = verifying_keys.get(kid) else {
        return Err(wire_unauthenticated(format!(
            "unknown wire signature kid `{kid}`"
        )));
    };
    let sig_bytes = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|_| wire_unauthenticated("invalid base64url in X-Axioma-Wire-Signature"))?;
    let sig_arr: [u8; 64] = sig_bytes
        .as_slice()
        .try_into()
        .map_err(|_| wire_unauthenticated("invalid Ed25519 signature byte length"))?;
    let sig = Signature::from_bytes(&sig_arr);

    // Canonicalize JSON payload via RFC 8785 JCS before verifying Ed25519 signature.
    let canonical_bytes = if raw_body.is_empty() {
        b"null".to_vec()
    } else {
        let val = parse_json_body_strict(raw_body)?;
        canonicalize_jcs_bytes(&val).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
        })?
    };
    let signed = WireSignatureInput {
        method,
        target,
        timestamp_secs,
        nonce,
        jcs_body: &canonical_bytes,
    };
    vk.verify_strict(&signed.signing_bytes(), &sig).map_err(|_| {
        wire_unauthenticated(
            "X-Axioma-Wire-Signature Ed25519 verification failed over method, target, timestamp, nonce and RFC 8785 JCS payload",
        )
    })?;

    if timestamp_secs.abs_diff(now_epoch_secs) > WIRE_SIGNATURE_MAX_SKEW_SECS.unsigned_abs() {
        return Err(wire_unauthenticated(format!(
            "X-Axioma-Wire-Signature timestamp outside the ±{WIRE_SIGNATURE_MAX_SKEW_SECS}s clock skew"
        )));
    }
    // Only authenticated requests may occupy replay-store entries.
    replay_store
        .check_and_insert_within(
            &format!("wire:{kid}:{nonce}"),
            now_epoch_secs,
            WIRE_NONCE_WINDOW_SECS,
        )
        .map_err(|_| wire_unauthenticated("X-Axioma-Wire-Signature nonce already used"))?;
    Ok(kid.to_owned())
}

#[cfg(test)]
mod wire_signature_tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    const NOW: i64 = 1_800_000_000;
    const NONCE: &str = "nonce-0123456789abcdef";
    const BODY: &[u8] = br#"{"b":1,"a":2}"#;

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn keys() -> HashMap<String, VerifyingKey> {
        HashMap::from([("k1".to_owned(), key().verifying_key())])
    }

    fn header(method: &str, target: &str, ts: i64, nonce: &str) -> HeaderMap {
        let jcs = br#"{"a":2,"b":1}"#;
        let value = WireSignatureInput {
            method,
            target,
            timestamp_secs: ts,
            nonce,
            jcs_body: jcs,
        }
        .header_value("k1", &key());
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Axioma-Wire-Signature",
            HeaderValue::from_str(&value).unwrap(),
        );
        headers
    }

    fn verify(
        headers: &HeaderMap,
        method: &str,
        target: &str,
        store: &JtiReplayStore,
        now: i64,
    ) -> Result<String, ProblemDetails> {
        verify_axioma_wire_signature(headers, method, target, BODY, &keys(), store, now)
    }

    #[test]
    fn accepts_a_fresh_request_and_canonicalizes_the_body() {
        let store = JtiReplayStore::default();
        let h = header("POST", "/api/v1/seams/finbridge/wakeup", NOW, NONCE);
        let kid = verify(&h, "post", "/api/v1/seams/finbridge/wakeup", &store, NOW).unwrap();
        assert_eq!(kid, "k1");
    }

    #[test]
    fn rejects_a_replayed_nonce_even_inside_the_skew_window() {
        let store = JtiReplayStore::default();
        let h = header("POST", "/api/v1/seams/finbridge/wakeup", NOW, NONCE);
        verify(&h, "POST", "/api/v1/seams/finbridge/wakeup", &store, NOW).unwrap();
        let err = verify(
            &h,
            "POST",
            "/api/v1/seams/finbridge/wakeup",
            &store,
            NOW + 5,
        )
        .unwrap_err();
        assert!(err.detail.contains("nonce already used"), "{}", err.detail);
    }

    #[test]
    fn nonce_stays_recorded_until_the_signature_can_no_longer_verify() {
        let store = JtiReplayStore::default();
        // Signed at the far edge of the future skew, so it verifies until NOW + 2 * skew.
        let ts = NOW + WIRE_SIGNATURE_MAX_SKEW_SECS;
        let h = header("POST", "/api/v1/seams/x", ts, NONCE);
        verify(&h, "POST", "/api/v1/seams/x", &store, NOW).unwrap();
        let last_valid = ts + WIRE_SIGNATURE_MAX_SKEW_SECS;
        assert!(verify(&h, "POST", "/api/v1/seams/x", &store, last_valid).is_err());
        let err = verify(&h, "POST", "/api/v1/seams/x", &store, last_valid + 1).unwrap_err();
        assert!(err.detail.contains("clock skew"), "{}", err.detail);
    }

    #[test]
    fn rejects_use_on_another_route_or_method() {
        let store = JtiReplayStore::default();
        let h = header("POST", "/api/v1/seams/finbridge/wakeup", NOW, NONCE);
        assert!(verify(&h, "POST", "/api/v1/seams/other/wakeup", &store, NOW).is_err());
        assert!(verify(&h, "PUT", "/api/v1/seams/finbridge/wakeup", &store, NOW).is_err());
        assert!(
            verify(
                &h,
                "POST",
                "/api/v1/seams/finbridge/wakeup?a=1",
                &store,
                NOW
            )
            .is_err()
        );
        // Failed attempts must not burn the nonce of the legitimate request.
        assert!(verify(&h, "POST", "/api/v1/seams/finbridge/wakeup", &store, NOW).is_ok());
    }

    #[test]
    fn enforces_a_bounded_clock_skew_in_both_directions() {
        let skew = WIRE_SIGNATURE_MAX_SKEW_SECS;
        for (ts, ok) in [
            (NOW - skew, true),
            (NOW + skew, true),
            (NOW - skew - 1, false),
            (NOW + skew + 1, false),
        ] {
            let store = JtiReplayStore::default();
            let h = header("POST", "/p", ts, NONCE);
            assert_eq!(verify(&h, "POST", "/p", &store, NOW).is_ok(), ok, "ts={ts}");
        }
    }

    #[test]
    fn rejects_unsigned_timestamp_malformed_nonce_and_old_header_format() {
        let store = JtiReplayStore::default();
        // Timestamp changed after signing.
        let tampered = header("POST", "/p", NOW, NONCE)
            .get("X-Axioma-Wire-Signature")
            .unwrap()
            .to_str()
            .unwrap()
            .replace(&format!("ts={NOW}"), &format!("ts={}", NOW + 1));
        let mut h = HeaderMap::new();
        h.insert(
            "X-Axioma-Wire-Signature",
            HeaderValue::from_str(&tampered).unwrap(),
        );
        assert!(verify(&h, "POST", "/p", &store, NOW).is_err());
        // Nonce too short.
        let h = header("POST", "/p", NOW, "short");
        assert!(verify(&h, "POST", "/p", &store, NOW).is_err());
        // Pre-binding format without ts/nonce.
        let mut old = HeaderMap::new();
        old.insert(
            "X-Axioma-Wire-Signature",
            HeaderValue::from_static("ed25519;kid=k1;sig=AAAA"),
        );
        assert!(verify(&old, "POST", "/p", &store, NOW).is_err());
    }

    #[test]
    fn rejects_duplicate_header_fields() {
        let store = JtiReplayStore::default();
        let value = header("POST", "/p", NOW, NONCE)
            .get("X-Axioma-Wire-Signature")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let mut h = HeaderMap::new();
        h.insert(
            "X-Axioma-Wire-Signature",
            HeaderValue::from_str(&format!("{value};nonce=another-nonce-0123456789")).unwrap(),
        );
        assert!(verify(&h, "POST", "/p", &store, NOW).is_err());
    }
}

#[cfg(test)]
mod sibling_token_tests {
    use super::*;
    use ed25519_dalek::{Signer as _, SigningKey};

    fn token(iat: i64, exp: i64) -> (String, HashMap<String, VerifyingKey>) {
        let key = SigningKey::from_bytes(&[9u8; 32]);
        let header = r#"{"alg":"EdDSA","crv":"Ed25519","kid":"k","typ":"axioma.sibling+jwt"}"#;
        let claims = serde_json::json!({
            "iss": "urn:axioma:flexcrm", "aud": "urn:axioma:aifina", "jti": "j1",
            "iat": iat, "exp": exp,
            "account_id": "ten_01J00000000000000000000001",
            "company_id": "org_01J00000000000000000000001",
            "subject_id": "usr_01J00000000000000000000001",
            "active_role_id": "role", "crm_policy_epoch": 1, "aifina_policy_epoch": 1,
            "actor_kind": "human",
        })
        .to_string();
        let input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header),
            URL_SAFE_NO_PAD.encode(claims)
        );
        let sig = URL_SAFE_NO_PAD.encode(key.sign(input.as_bytes()).to_bytes());
        (
            format!("{input}.{sig}"),
            HashMap::from([("k".to_owned(), key.verifying_key())]),
        )
    }

    #[test]
    fn a_signed_token_with_extreme_timestamps_is_rejected_without_panicking() {
        for (iat, exp) in [(i64::MAX - 10, i64::MAX), (i64::MIN, i64::MIN + 10)] {
            let (jws, keys) = token(iat, exp);
            let result = verify_flex_sibling_token(
                &jws,
                &keys,
                &JtiReplayStore::default(),
                |_| 1,
                1_800_000_000,
            );
            assert!(result.is_err(), "iat={iat} exp={exp}");
        }
    }

    #[test]
    fn a_fresh_signed_token_is_accepted() {
        let now = 1_800_000_000;
        let (jws, keys) = token(now, now + 30);
        assert!(
            verify_flex_sibling_token(&jws, &keys, &JtiReplayStore::default(), |_| 1, now).is_ok()
        );
    }
}
