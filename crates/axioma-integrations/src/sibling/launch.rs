//! Signed `X-Axioma-Sibling-Token` Ed25519 JWS verification and launch identity rules.

use std::collections::HashMap;

use aifina_core::{
    ActorId, ActorKind, OrgId, ProblemDetails, TenantId, canonicalize_jcs_bytes, scan_json_strict,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use uuid::{Uuid, Variant, Version};

use super::{denied, invalid};

/// Maximum allowed token lifetime (`exp - iat <= 45s`).
pub const MAX_TOKEN_TTL_SEC: i64 = 45;
/// Maximum tolerated clock skew (`±5s`).
pub const CLOCK_SKEW_SEC: i64 = 5;

/// Protected JWS header for `X-Axioma-Sibling-Token`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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

/// Generic claims payload inside `X-Axioma-Sibling-Token` (`TTL <= 45s`, `±5s` clock skew).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiblingJwsClaims<E = u64> {
    /// Issuer admitted by the host policy.
    pub iss: String,
    /// Audience required by the host policy.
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
    /// Sibling policy epoch.
    pub sibling_policy_epoch: u64,
    /// Expected local policy epoch (mismatch -> `409 aifina.auth.policy_epoch_stale`).
    pub target_policy_epoch: E,
    /// Actor kind (`"human"`, `"ai"`, `"service"`).
    pub actor_kind: String,
}

/// Authenticated identity form. External UUIDs require a scoped deployment binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Identity {
    /// Verified local prefixed ULID identifiers.
    Local(TenantId, OrgId, ActorId),
    /// Three verified external UUIDv7 identifiers.
    External,
}

/// Produced exclusively after verifying JWS signature, headers, and time window.
#[derive(Debug, Clone)]
pub struct VerifiedLaunch {
    claims: SiblingJwsClaims<Option<u64>>,
    minimum: Option<u64>,
    identity: Identity,
    actor_kind: ActorKind,
}

impl VerifiedLaunch {
    /// Authenticated form of the three identity claims.
    #[must_use]
    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// Classification covered by the sibling signature.
    #[must_use]
    pub const fn actor_kind(&self) -> ActorKind {
        self.actor_kind
    }

    /// Claims authenticated by the pinned verifying key.
    #[must_use]
    pub fn claims(&self) -> &SiblingJwsClaims<Option<u64>> {
        &self.claims
    }

    /// Evaluates the signed epoch precondition against current local policy epoch.
    pub fn check_epoch(&self, current: u64) -> Result<(), ProblemDetails> {
        check_policy_epoch(
            self.claims.target_policy_epoch,
            self.minimum,
            current,
            "target_policy_epoch",
        )
    }
}

/// Trusted issuers and expected recipient of sibling launch tokens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiblingPolicy {
    /// Issuers admitted by this host.
    pub allowed_issuers: Vec<String>,
    /// Required token audience.
    pub audience: String,
}

impl Default for SiblingPolicy {
    fn default() -> Self {
        Self {
            allowed_issuers: vec!["urn:axioma:sibling".into()],
            audience: "urn:axioma:host".into(),
        }
    }
}

/// Parses the canonical hyphenated UUIDv7 representation used across external seams.
pub fn uuid_v7(id: &str) -> Result<Uuid, ProblemDetails> {
    let uuid = Uuid::parse_str(id).map_err(invalid)?;
    if uuid.get_version() != Some(Version::SortRand)
        || uuid.get_variant() != Variant::RFC4122
        || uuid.hyphenated().to_string() != id
    {
        return Err(invalid("expected canonical UUIDv7"));
    }
    Ok(uuid)
}

/// Verifies compact Ed25519 JWS structure, strict header fields, and signature, returning
/// the decoded header and verified raw payload bytes.
pub fn verify_jws_envelope(
    token: &str,
    keys: &HashMap<String, VerifyingKey>,
) -> Result<(SiblingJwsHeader, Vec<u8>), ProblemDetails> {
    let (signed, sig) = token
        .rsplit_once('.')
        .ok_or_else(|| invalid("missing signature"))?;
    let (header_b64, payload_b64) = signed
        .split_once('.')
        .ok_or_else(|| invalid("missing payload"))?;
    let header: SiblingJwsHeader =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header_b64).map_err(invalid)?)
            .map_err(invalid)?;
    if header.alg != "EdDSA"
        || header.crv != "Ed25519"
        || header.typ != "axioma.sibling+jwt"
        || header.kid.is_empty()
    {
        return Err(invalid("unsupported sibling header"));
    }
    let sig =
        Signature::from_slice(&URL_SAFE_NO_PAD.decode(sig).map_err(invalid)?).map_err(invalid)?;
    keys.get(&header.kid)
        .ok_or_else(|| invalid("unknown sibling key"))?
        .verify_strict(signed.as_bytes(), &sig)
        .map_err(invalid)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload_b64).map_err(invalid)?;
    Ok((header, bytes))
}

/// Borrowed claim attributes checked by [`validate_claim_window_and_actor`].
#[derive(Debug, Clone, Copy)]
pub struct ClaimWindowCheck<'a> {
    /// Issuer claim (`iss`).
    pub iss: &'a str,
    /// Audience claim (`aud`).
    pub aud: &'a str,
    /// Single-use token ID (`jti`).
    pub jti: &'a str,
    /// Issued-at Unix epoch seconds (`iat`).
    pub iat: i64,
    /// Expiration Unix epoch seconds (`exp`).
    pub exp: i64,
    /// Asserted role identifier (`active_role_id`).
    pub active_role_id: &'a str,
    /// Actor kind string (`"human"`, `"ai"`, `"service"`).
    pub actor_kind: &'a str,
}

/// Validates policy issuer/audience, non-empty JTI, `<= 45s` TTL, `±5s` clock skew,
/// non-empty role, and actor kind.
pub fn validate_claim_window_and_actor(
    policy: &SiblingPolicy,
    check: &ClaimWindowCheck<'_>,
    now: i64,
) -> Result<ActorKind, ProblemDetails> {
    if !policy
        .allowed_issuers
        .iter()
        .any(|allowed| allowed == check.iss)
        || check.aud != policy.audience
        || check.jti.trim().is_empty()
        || !(1..=MAX_TOKEN_TTL_SEC).contains(&check.exp.saturating_sub(check.iat))
        || !(check.iat.saturating_sub(CLOCK_SKEW_SEC)..=check.exp.saturating_add(CLOCK_SKEW_SEC))
            .contains(&now)
    {
        return Err(invalid(
            "invalid sibling audience, issuer, JTI or validity window",
        ));
    }
    if check.active_role_id.trim().is_empty() {
        return Err(denied());
    }
    match check.actor_kind {
        "human" => Ok(ActorKind::Human),
        "ai" => Ok(ActorKind::Ai),
        "service" => Ok(ActorKind::Service),
        _ => Err(invalid("unknown actor kind")),
    }
}

/// Classifies local vs external identity and enforces canonical RFC 8785 JCS on external launches.
pub fn classify_launch_identity(
    account_id: &str,
    company_id: &str,
    subject_id: &str,
    has_exact_epoch: bool,
    raw_bytes: &[u8],
    parsed_json: &serde_json::Value,
) -> Result<Identity, ProblemDetails> {
    if account_id.starts_with("ten_") {
        if !has_exact_epoch {
            return Err(invalid("local launch requires exact epoch"));
        }
        Ok(Identity::Local(
            TenantId::parse(account_id).map_err(invalid)?,
            OrgId::parse(company_id).map_err(invalid)?,
            ActorId::parse(subject_id).map_err(invalid)?,
        ))
    } else {
        for id in [account_id, company_id, subject_id] {
            uuid_v7(id)?;
        }
        scan_json_strict(raw_bytes).map_err(invalid)?;
        if canonicalize_jcs_bytes(parsed_json).map_err(invalid)? != raw_bytes {
            return Err(invalid("noncanonical sibling payload"));
        }
        Ok(Identity::External)
    }
}

/// Shared exact-or-minimum local policy epoch check returning `409 aifina.auth.policy_epoch_stale`.
pub fn check_policy_epoch(
    exact: Option<u64>,
    minimum: Option<u64>,
    current: u64,
    field_name: &str,
) -> Result<(), ProblemDetails> {
    if exact.is_some_and(|e| e != current) || minimum.is_some_and(|min| min > current) {
        return Err(ProblemDetails::from_code(
            "aifina.auth.policy_epoch_stale",
            "sibling launch requires another local policy epoch",
        )
        .with_violations(vec![aifina_core::ProblemViolation {
            field: field_name.to_owned(),
            code: "current_epoch".into(),
            message: current.to_string(),
        }]));
    }
    Ok(())
}

/// Authenticates a compact `X-Axioma-Sibling-Token` Ed25519 JWS and validates its claims.
pub fn verify(
    token: &str,
    keys: &HashMap<String, VerifyingKey>,
    policy: &SiblingPolicy,
    now: i64,
) -> Result<VerifiedLaunch, ProblemDetails> {
    let (_header, bytes) = verify_jws_envelope(token, keys)?;
    let claims: SiblingJwsClaims<Option<u64>> = serde_json::from_slice(&bytes).map_err(invalid)?;
    let json: serde_json::Value = serde_json::from_slice(&bytes).map_err(invalid)?;
    let epoch = json.get("target_policy_epoch");
    let minimum = json
        .get("target_epoch_min")
        .map(|v| v.as_u64().ok_or_else(|| invalid("invalid epoch minimum")))
        .transpose()?;
    if epoch.is_some() && (claims.target_policy_epoch.is_none() || minimum.is_some()) {
        return Err(invalid("invalid epoch conditions"));
    }
    let actor_kind = validate_claim_window_and_actor(
        policy,
        &ClaimWindowCheck {
            iss: &claims.iss,
            aud: &claims.aud,
            jti: &claims.jti,
            iat: claims.iat,
            exp: claims.exp,
            active_role_id: &claims.active_role_id,
            actor_kind: &claims.actor_kind,
        },
        now,
    )?;
    let identity = classify_launch_identity(
        &claims.account_id,
        &claims.company_id,
        &claims.subject_id,
        epoch.is_some(),
        &bytes,
        &json,
    )?;
    Ok(VerifiedLaunch {
        claims,
        minimum,
        identity,
        actor_kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sibling::{
        Placement, Principal, default_external_system, resolve_unique_placement,
        verify_principal_and_staff_epoch,
    };
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    #[test]
    fn verifies_sibling_jws_placement_and_live_staff_epoch()
    -> Result<(), Box<dyn std::error::Error>> {
        let header = SiblingJwsHeader {
            alg: "EdDSA".into(),
            crv: "Ed25519".into(),
            kid: "k1".into(),
            typ: "axioma.sibling+jwt".into(),
        };
        let claims = json!({
            "iss": "urn:axioma:sibling",
            "aud": "urn:axioma:host",
            "jti": "jti-001",
            "iat": 1_000,
            "exp": 1_045,
            "account_id": "01963a80-7c10-7000-8000-112233445566",
            "company_id": "01963a80-7c10-7000-8000-aabbccddeeff",
            "subject_id": "01963a80-7c10-7000-8000-998877665544",
            "active_role_id": "venue_manager",
            "actor_kind": "human",
            "sibling_policy_epoch": 5,
            "target_policy_epoch": 3
        });
        let signed = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(canonicalize_jcs_bytes(&header)?),
            URL_SAFE_NO_PAD.encode(canonicalize_jcs_bytes(&claims)?),
        );
        let sk = SigningKey::from_bytes(&[11_u8; 32]);
        let token = format!(
            "{signed}.{}",
            URL_SAFE_NO_PAD.encode(sk.sign(signed.as_bytes()).to_bytes())
        );
        let keys = HashMap::from([("k1".to_owned(), sk.verifying_key())]);
        let verified = verify(&token, &keys, &SiblingPolicy::default(), 1_020)?;
        assert_eq!(verified.identity(), &Identity::External);
        assert_eq!(verified.actor_kind(), ActorKind::Human);
        verified.check_epoch(3)?;
        assert!(verified.check_epoch(4).is_err());

        let actor_id = ActorId::generate();
        let placements = [Placement {
            external_system: default_external_system(),
            account_id: "01963a80-7c10-7000-8000-112233445566".into(),
            company_id: "01963a80-7c10-7000-8000-aabbccddeeff".into(),
            tenant_id: TenantId::generate(),
            org_id: OrgId::generate(),
            principals: vec![Principal {
                actor_id: actor_id.clone(),
                actor_kind: ActorKind::Human,
                role: "venue_manager".into(),
                persona: "manager".into(),
                staff_epoch: 7,
            }],
        }];
        let resolved = resolve_unique_placement(
            &placements,
            verified.identity(),
            &verified.claims().account_id,
            &verified.claims().company_id,
        )?;
        let grant = verify_principal_and_staff_epoch(
            resolved,
            &actor_id,
            ActorKind::Human,
            "venue_manager",
            7,
        )?;
        assert_eq!(grant.persona, "manager");
        assert!(
            verify_principal_and_staff_epoch(
                resolved,
                &actor_id,
                ActorKind::Human,
                "venue_manager",
                8,
            )
            .is_err()
        );
        Ok(())
    }
}
