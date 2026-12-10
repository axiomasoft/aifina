//! Signed sibling launch contracts.
use super::{denied, invalid};
use aifina_core::{
    ActorId, ActorKind, OrgId, ProblemDetails, TenantId, canonicalize_jcs_bytes, scan_json_strict,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::{Uuid, Variant, Version};

/// Protected JWS header for `X-Sibling-Token` (`S03.02 §3.1`).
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

/// Claims payload inside `X-Sibling-Token` (`TTL <= 45s`, `±5s` clock skew).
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
    #[serde(alias = "crm_policy_epoch")]
    pub sibling_policy_epoch: u64,
    /// Expected AiFina policy epoch (mismatch -> `409 aifina.auth.policy_epoch_stale`).
    pub aifina_policy_epoch: E,
    /// Actor kind (`"human"`, `"ai"`, `"service"`).
    pub actor_kind: String,
}

/// Authenticated identity form. External UUIDs still require a scoped deployment binding.
#[derive(Debug)]
pub enum Identity {
    /// Verified legacy internal identifiers.
    Local(TenantId, OrgId, ActorId),
    /// Three verified external UUIDv7 identifiers.
    External,
}

/// Produced only after verification of the signed segments and their time window.
pub struct VerifiedLaunch {
    claims: SiblingJwsClaims<Option<u64>>,
    minimum: Option<u64>,
    identity: Identity,
    actor_kind: ActorKind,
}

impl VerifiedLaunch {
    /// Authenticated form of the three identity claims.
    pub fn identity(&self) -> &Identity {
        &self.identity
    }
    /// Classification covered by the sibling signature.
    pub fn actor_kind(&self) -> ActorKind {
        self.actor_kind
    }

    /// Claims authenticated by the pinned key.
    pub fn claims(&self) -> &SiblingJwsClaims<Option<u64>> {
        &self.claims
    }

    /// Evaluate the signed precondition against current local policy.
    pub fn check_epoch(&self, current: u64) -> Result<(), ProblemDetails> {
        if self
            .claims
            .aifina_policy_epoch
            .is_some_and(|e| e != current)
            || self.minimum.is_some_and(|min| min > current)
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.policy_epoch_stale",
                "sibling launch requires another local policy epoch",
            )
            .with_violations(vec![aifina_core::ProblemViolation {
                field: "aifina_policy_epoch".into(),
                code: "current_epoch".into(),
                message: current.to_string(),
            }]));
        }
        Ok(())
    }

    /// Recover the original mandatory exact-epoch DTO.
    pub fn legacy_claims(&self) -> Result<SiblingJwsClaims, ProblemDetails> {
        serde_json::from_value(serde_json::to_value(&self.claims).map_err(invalid)?)
            .map_err(invalid)
    }
}

/// Parse the canonical hyphenated UUIDv7 representation used by the seam.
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

/// Trusted issuers and expected recipient of sibling launch tokens.
#[derive(Clone, Debug)]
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
            audience: "urn:axioma:aifina".into(),
        }
    }
}

/// Authenticate the compact JWS over its original segments and validate its claims.
pub fn verify(
    token: &str,
    keys: &HashMap<String, VerifyingKey>,
    policy: &SiblingPolicy,
    now: i64,
) -> Result<VerifiedLaunch, ProblemDetails> {
    let (signed, sig) = token
        .rsplit_once('.')
        .ok_or_else(|| invalid("missing signature"))?;
    let (header, payload) = signed
        .split_once('.')
        .ok_or_else(|| invalid("missing payload"))?;
    let header: SiblingJwsHeader =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header).map_err(invalid)?)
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
    let bytes = URL_SAFE_NO_PAD.decode(payload).map_err(invalid)?;
    let claims: SiblingJwsClaims<Option<u64>> = serde_json::from_slice(&bytes).map_err(invalid)?;
    let json: serde_json::Value = serde_json::from_slice(&bytes).map_err(invalid)?;
    let epoch = json.get("aifina_policy_epoch");
    let minimum = json
        .get("aifina_epoch_min")
        .map(|v| v.as_u64().ok_or_else(|| invalid("invalid epoch minimum")))
        .transpose()?;
    if epoch.is_some() && (claims.aifina_policy_epoch.is_none() || minimum.is_some()) {
        return Err(invalid("invalid epoch conditions"));
    }
    if !policy.allowed_issuers.contains(&claims.iss)
        || claims.aud != policy.audience
        || claims.jti.trim().is_empty()
        || !(1..=45).contains(&claims.exp.saturating_sub(claims.iat))
        || !(claims.iat.saturating_sub(5)..=claims.exp.saturating_add(5)).contains(&now)
    {
        return Err(invalid(
            "invalid sibling audience, issuer, JTI or validity window",
        ));
    }
    if claims.active_role_id.trim().is_empty() {
        return Err(denied());
    }
    let actor_kind = match claims.actor_kind.as_str() {
        "human" => ActorKind::Human,
        "ai" => ActorKind::Ai,
        "service" => ActorKind::Service,
        _ => return Err(invalid("unknown actor kind")),
    };
    let identity = if claims.account_id.starts_with("ten_") {
        if epoch.is_none() {
            return Err(invalid("legacy launch requires exact epoch"));
        }
        Identity::Local(
            TenantId::parse(&claims.account_id).map_err(invalid)?,
            OrgId::parse(&claims.company_id).map_err(invalid)?,
            ActorId::parse(&claims.subject_id).map_err(invalid)?,
        )
    } else {
        for id in [&claims.account_id, &claims.company_id, &claims.subject_id] {
            uuid_v7(id)?;
        }
        scan_json_strict(&bytes).map_err(invalid)?;
        if canonicalize_jcs_bytes(&json).map_err(invalid)? != bytes {
            return Err(invalid("noncanonical sibling payload"));
        }
        Identity::External
    };
    Ok(VerifiedLaunch {
        claims,
        minimum,
        identity,
        actor_kind,
    })
}
