//! Signed sibling launch contracts delegating cryptographic and window verification
//! to `axioma_integrations::sibling`.

use std::collections::HashMap;

use aifina_core::{ActorKind, ProblemDetails};
use axioma_integrations::sibling::{
    self as generic, ClaimWindowCheck, Identity, check_policy_epoch, classify_launch_identity,
    invalid, validate_claim_window_and_actor, verify_jws_envelope,
};
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

/// Claims payload inside `X-Sibling-Token` / `X-Axioma-Sibling-Token` (`TTL <= 45s`, `±5s` skew).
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
    /// Sibling policy epoch (accepts legacy external alias at bridge boundary).
    #[serde(alias = "crm_policy_epoch")]
    pub sibling_policy_epoch: u64,
    /// Expected local policy epoch (mismatch -> `409 aifina.auth.policy_epoch_stale`).
    #[serde(alias = "target_policy_epoch")]
    pub aifina_policy_epoch: E,
    /// Actor kind (`"human"`, `"ai"`, `"service"`).
    pub actor_kind: String,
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
        check_policy_epoch(
            self.claims.aifina_policy_epoch,
            self.minimum,
            current,
            "aifina_policy_epoch",
        )
    }

    /// Recover the original mandatory exact-epoch DTO.
    pub fn legacy_claims(&self) -> Result<SiblingJwsClaims, ProblemDetails> {
        serde_json::from_value(serde_json::to_value(&self.claims).map_err(invalid)?)
            .map_err(invalid)
    }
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

impl SiblingPolicy {
    /// Projects this bridge policy onto the generic `axioma_integrations::sibling::SiblingPolicy`.
    #[must_use]
    pub fn to_generic(&self) -> generic::SiblingPolicy {
        generic::SiblingPolicy {
            allowed_issuers: self.allowed_issuers.clone(),
            audience: self.audience.clone(),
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
    let (_header, bytes) = verify_jws_envelope(token, keys)?;
    let claims: SiblingJwsClaims<Option<u64>> = serde_json::from_slice(&bytes).map_err(invalid)?;
    let json: serde_json::Value = serde_json::from_slice(&bytes).map_err(invalid)?;
    let epoch = json
        .get("aifina_policy_epoch")
        .or_else(|| json.get("target_policy_epoch"));
    if json.get("aifina_epoch_min").is_some() && json.get("target_epoch_min").is_some() {
        return Err(invalid("duplicate epoch minimum"));
    }
    let minimum = json
        .get("aifina_epoch_min")
        .or_else(|| json.get("target_epoch_min"))
        .map(|v| v.as_u64().ok_or_else(|| invalid("invalid epoch minimum")))
        .transpose()?;
    if epoch.is_some() && (claims.aifina_policy_epoch.is_none() || minimum.is_some()) {
        return Err(invalid("invalid epoch conditions"));
    }
    let actor_kind = validate_claim_window_and_actor(
        &policy.to_generic(),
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
