//! Signed sibling launch contracts delegating cryptographic and window verification
//! to `erp_sdk_integrations::sibling`.

use std::collections::HashMap;

use erp_sdk_integrations::sibling::{
    self as generic, ClaimWindowCheck, Identity, check_policy_epoch, classify_launch_identity,
    denied, invalid, validate_claim_window_and_actor, verify_jws_envelope,
};
use ed25519_dalek::VerifyingKey;
use aifina_core::{ActorKind, ProblemDetails};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Canonical delegated-read profile identifier (`F1`).
pub const DELEGATED_READ_PROFILE_V1: &str = "f1_read_v1";

/// Per-request cryptographic binding for read-only delegated sibling operations (`F1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DelegatedReadBinding {
    /// Explicit read-only profile identifier (must equal [`DELEGATED_READ_PROFILE_V1`]).
    pub profile: String,
    /// Exact HTTP method bound to this single-use confirmation (`GET` or allowlisted read-only `POST`).
    pub method: String,
    /// Logical read operation identifier matched against `(method, path)`.
    pub operation: String,
    /// Exact request target (`path` or `path?query`) bound to this confirmation.
    pub target: String,
    /// Lowercase hex SHA-256 digest of the exact request body bytes.
    pub body_sha256: String,
    /// Confirmed company link mapping version (`m`).
    pub mapping_version: u64,
    /// Confirmed resource placement assignment epoch.
    pub assignment_epoch: u64,
    /// Active personal seat allocation identifier (`s6`).
    pub seat_allocation_id: String,
    /// Active personal seat allocation epoch (`s6`).
    pub seat_epoch: u64,
}

/// Maps an allowlisted F1 read-only `(method, path)` pair to its canonical operation name.
///
/// Any write endpoint (including `POST /api/v1/seams/sibling/deals/{D}/invoices` and `/mcp/v1`)
/// returns `None` and is rejected fail-closed.
#[must_use]
pub fn delegated_read_operation(method: &str, path: &str) -> Option<&'static str> {
    let rest = path.strip_prefix("/api/v1/seams/sibling/")?;
    let segments: Vec<&str> = rest.split('/').collect();
    if segments
        .iter()
        .any(|s| s.is_empty() || *s == "." || *s == "..")
    {
        return None;
    }
    match (method, segments.as_slice()) {
        ("GET", ["deals", _deal_uuid, "invoices"]) => Some("deals.invoices.list"),
        ("POST", ["deals", "settlement-snapshots", "batch"]) => {
            Some("deals.settlement.batch_snapshot_v2")
        }
        ("POST", ["deals", "settlement-subscriptions", "snapshot"]) => {
            Some("deals.settlement.subscription_snapshot_v1")
        }
        ("POST", ["deals", "settlement-subscriptions", "changes"]) => {
            Some("deals.settlement.subscription_changes_v1")
        }
        ("GET", ["deals", _deal_uuid, "settlement-snapshot"]) => {
            Some("deals.settlement.snapshot_v2")
        }
        ("GET", ["deals", _deal_uuid, "invoices", _invoice_id]) => Some("deals.invoices.get"),
        (
            "GET",
            [
                "deals",
                _deal_uuid,
                "invoices",
                _invoice_id,
                "settlement-history",
            ],
        ) => Some("deals.settlement.history_v2"),
        ("GET", ["deals", _deal_uuid, "invoices", _invoice_id, "pdf"]) => {
            Some("deals.invoices.pdf")
        }
        ("GET", ["screens", "invoice"]) => Some("screens.invoice"),
        ("POST", ["invoice", "grid-window"]) => Some("invoice.grid_window"),
        ("POST", ["invoice", "form-preview"]) => Some("invoice.form_preview"),
        _ => None,
    }
}

/// Computes the lowercase hex SHA-256 digest of a request body for [`DelegatedReadBinding`].
#[must_use]
pub fn body_sha256_hex(raw_body: &[u8]) -> String {
    format!("{:x}", Sha256::digest(raw_body))
}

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
    request_binding: Option<DelegatedReadBinding>,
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

    /// Optional F1 delegated-read request binding authenticated by the pinned key.
    pub fn request_binding(&self) -> Option<&DelegatedReadBinding> {
        self.request_binding.as_ref()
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

    /// Evaluate the signed sibling policy epoch against the live external policy epoch.
    pub fn check_sibling_epoch(&self, current: u64) -> Result<(), ProblemDetails> {
        check_policy_epoch(
            Some(self.claims.sibling_policy_epoch),
            None,
            current,
            "sibling_policy_epoch",
        )
    }

    /// Verify that a delegated-read confirmation matches the actual HTTP method, target, and body.
    ///
    /// Returns `Ok(None)` when the token does not carry an F1 request binding (legacy profile).
    /// When `request_binding` is present, any mismatch or non-allowlisted route fails closed with `403`.
    pub fn verify_request_binding(
        &self,
        method: &str,
        path: &str,
        target: &str,
        raw_body: &[u8],
    ) -> Result<Option<&DelegatedReadBinding>, ProblemDetails> {
        let Some(binding) = self.request_binding.as_ref() else {
            return Ok(None);
        };
        let Some(expected_op) = delegated_read_operation(method, path) else {
            return Err(denied().with_hint("Delegated read profile permits read-only operations."));
        };
        if binding.method != method || binding.operation != expected_op || binding.target != target
        {
            return Err(denied());
        }
        let actual_hash = body_sha256_hex(raw_body);
        if binding.body_sha256 != actual_hash {
            return Err(denied());
        }
        Ok(Some(binding))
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
    /// Projects this bridge policy onto the generic `erp_sdk_integrations::sibling::SiblingPolicy`.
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
    let request_binding = json
        .get("request_binding")
        .map(|v| serde_json::from_value::<DelegatedReadBinding>(v.clone()).map_err(invalid))
        .transpose()?;
    if let Some(binding) = request_binding.as_ref() {
        validate_delegated_read_binding(binding)?;
        if claims.sibling_policy_epoch == 0 {
            return Err(invalid(
                "delegated read requires positive sibling_policy_epoch",
            ));
        }
        match claims.aifina_policy_epoch {
            Some(ep) if ep > 0 && minimum.is_none() => {}
            _ => {
                return Err(invalid(
                    "delegated read requires positive exact aifina_policy_epoch",
                ));
            }
        }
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
        request_binding,
        identity,
        actor_kind,
    })
}

fn validate_delegated_read_binding(binding: &DelegatedReadBinding) -> Result<(), ProblemDetails> {
    if binding.profile != DELEGATED_READ_PROFILE_V1 {
        return Err(invalid("unsupported delegated read profile"));
    }
    if binding.mapping_version == 0 || binding.assignment_epoch == 0 || binding.seat_epoch == 0 {
        return Err(invalid("delegated read versions must be positive"));
    }
    if binding.seat_allocation_id.trim().is_empty()
        || binding.method.trim().is_empty()
        || binding.operation.trim().is_empty()
        || binding.target.trim().is_empty()
    {
        return Err(invalid("missing delegated read binding fields"));
    }
    if binding.body_sha256.len() != 64
        || !binding
            .body_sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid("invalid delegated read body_sha256"));
    }
    Ok(())
}
