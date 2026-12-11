//! Generic cross-product sibling session admission (`X-Axioma-Sibling-Token`),
//! `Placement` / `Principal` authority binding, live `staff_epoch` verification,
//! and 60-second single-use JTI replay protection (`integ_sibling_jti_claim`).

mod launch;
mod replay;

use std::future::Future;

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, TenantCtx, TenantId,
};
use serde::{Deserialize, Serialize};

pub use launch::{
    CLOCK_SKEW_SEC, ClaimWindowCheck, Identity, MAX_TOKEN_TTL_SEC, SiblingJwsClaims,
    SiblingJwsHeader, SiblingPolicy, VerifiedLaunch, check_policy_epoch, classify_launch_identity,
    uuid_v7, validate_claim_window_and_actor, verify, verify_jws_envelope,
};
pub use replay::{claim_jti_single_use, purge_expired_jti_claims};

/// Canonical HTTP header carrying a short-lived signed sibling launch token.
pub const SIBLING_TOKEN_HEADER: &str = "X-Axioma-Sibling-Token";
/// Duration of a committed single-use JTI claim from server admission time (`60s`).
pub const RETENTION_MS: i64 = 60_000;

/// Default external namespace for a sibling placement.
#[must_use]
pub fn default_external_system() -> String {
    "SIBLING".to_owned()
}

/// Malformed or unverifiable credential (`401`).
#[must_use]
pub fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.unauthenticated", detail.to_string())
}

/// Identity or staff assignment cannot authorize admission (`403`).
#[must_use]
pub fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.permission_denied",
        "no unique active sibling authority",
    )
}

/// Translate a backend failure to a retryable service error (`503`).
#[must_use]
pub fn unavailable(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.upstream_unavailable", detail.to_string())
        .with_status(503)
}

/// A matching JTI still has an active claim (`401`).
#[must_use]
pub fn replayed() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.sibling_token_replayed",
        "sibling JTI already consumed",
    )
}

/// Trusted binding between a sibling role and an assigned local persona.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Principal {
    /// Local user resolved through the subject link.
    pub actor_id: ActorId,
    /// Local classification prevents changing an AI assignment into a human.
    pub actor_kind: ActorKind,
    /// Exact role asserted by the sibling.
    pub role: String,
    /// Local persona to check against live role assignments.
    pub persona: String,
    /// Generation when the local staff binding was approved.
    pub staff_epoch: u64,
}

/// Trusted deployment scope for resolving external links on the local primary.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    /// Identity namespace provisioned by the host.
    #[serde(default = "default_external_system")]
    pub external_system: String,
    /// External account UUIDv7.
    pub account_id: String,
    /// External company UUIDv7.
    pub company_id: String,
    /// Owner of the organization.
    pub tenant_id: TenantId,
    /// Locally placed organization.
    pub org_id: OrgId,
    /// Operator-approved staff generation and persona mappings for this placement.
    pub principals: Vec<Principal>,
}

/// Correlated audit fields written in the replay transaction.
#[derive(Debug, Clone, Copy)]
pub struct Claim<'a> {
    /// Signed token identifier.
    pub jti: &'a str,
    /// Signed sibling policy epoch observation.
    pub sibling_policy_epoch: u64,
    /// Server-generated request correlation.
    pub correlation_id: &'a CommandReceiptId,
}

/// Admitted sibling subject bound to a verified [`Placement`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmittedSubject {
    /// Identity namespace of the admitted placement.
    #[serde(default = "default_external_system")]
    pub external_system: String,
    /// Original signed identity before local alias resolution.
    pub subject_id: String,
    /// External policy generation captured for audit.
    pub sibling_policy_epoch: u64,
}

impl AdmittedSubject {
    /// Binds a verified launch's signed subject to its admitted placement.
    #[must_use]
    pub fn admitted(launch: &VerifiedLaunch, placement: &Placement) -> Self {
        Self {
            external_system: placement.external_system.clone(),
            subject_id: launch.claims().subject_id.clone(),
            sibling_policy_epoch: launch.claims().sibling_policy_epoch,
        }
    }
}

/// Admission port whose successful return includes a committed 60s single-use JTI claim
/// and a live `staff_epoch` check.
pub trait SiblingAdmission {
    /// Binds verified claims to live authority and durably consumes the JTI.
    fn admit(
        &self,
        launch: VerifiedLaunch,
        now_ms: i64,
        correlation: CommandReceiptId,
    ) -> impl Future<Output = Result<(TenantCtx, AdmittedSubject), ProblemDetails>> + Send;
}

/// Resolves the unique trusted [`Placement`] matching the verified launch identity.
pub fn resolve_unique_placement<'a>(
    placements: &'a [Placement],
    identity: &Identity,
    account_id: &str,
    company_id: &str,
) -> Result<&'a Placement, ProblemDetails> {
    let mut matched = placements.iter().filter(|p| match identity {
        Identity::External => p.account_id == account_id && p.company_id == company_id,
        Identity::Local(tenant, org, _) => &p.tenant_id == tenant && &p.org_id == org,
    });
    let scope = matched.next().ok_or_else(denied)?;
    if matched.next().is_some() {
        return Err(denied());
    }
    Ok(scope)
}

/// Verifies a unique matching [`Principal`] grant in `placement` AND confirms that
/// `live_staff_epoch == grant.staff_epoch` (immediate `<1s` revocation on staff epoch bump).
pub fn verify_principal_and_staff_epoch<'a>(
    placement: &'a Placement,
    actor_id: &ActorId,
    actor_kind: ActorKind,
    active_role_id: &str,
    live_staff_epoch: u64,
) -> Result<&'a Principal, ProblemDetails> {
    let mut matches = placement.principals.iter().filter(|p| {
        &p.actor_id == actor_id && p.actor_kind == actor_kind && p.role == active_role_id
    });
    let grant = matches.next().ok_or_else(denied)?;
    if matches.next().is_some() || live_staff_epoch != grant.staff_epoch {
        return Err(denied());
    }
    Ok(grant)
}
