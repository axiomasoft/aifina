//! Sibling launch admission and deal projections.
pub mod advance_lock;
#[cfg(test)]
mod advance_lock_smoke;
pub mod attendance;
pub mod deal;
mod launch;
pub mod saga;
use aifina_core::{ActorId, CommandReceiptId, OrgId, ProblemDetails, TenantCtx, TenantId};
pub use launch::*;
use serde::Deserialize;

/// Default external namespace for a sibling placement.
pub fn default_external_system() -> String {
    "SIBLING".to_owned()
}

/// Malformed or unverifiable credential.
pub fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.unauthenticated", detail.to_string())
}
/// Identity or staff assignment cannot authorize admission.
pub fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.permission_denied",
        "no unique active sibling authority",
    )
}
/// Translate a backend failure to a retryable service error.
pub fn unavailable(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.upstream_unavailable", detail.to_string())
        .with_status(503)
}
/// A matching JTI still has an active claim.
pub fn replayed() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.sibling_token_replayed",
        "sibling JTI already consumed",
    )
}

/// Trusted deployment scope for resolving external links on the local primary.
#[derive(Deserialize)]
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

/// A successful return includes a committed JTI claim.
pub trait SiblingAdmission {
    /// Bind verified claims to current authority and durably consume the JTI.
    fn admit(
        &self,
        launch: VerifiedLaunch,
        now_ms: i64,
        correlation: CommandReceiptId,
    ) -> impl Future<Output = Result<(TenantCtx, saga::Subject), ProblemDetails>> + Send;
}

/// Duration of a committed claim from server admission time.
pub const RETENTION_MS: i64 = 60_000;

/// Trusted binding between a sibling role and an assigned local persona.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Principal {
    /// Local user resolved through the subject link.
    pub actor_id: ActorId,
    /// Local classification prevents changing an AI assignment into a human.
    pub actor_kind: aifina_core::ActorKind,
    /// Exact role asserted by the sibling.
    pub role: String,
    /// Local persona to check against live role assignments.
    pub persona: String,
    /// Generation when the local staff binding was approved.
    pub staff_epoch: u64,
}

/// Correlated audit fields written in the replay transaction.
pub struct Claim<'a> {
    /// Signed token identifier.
    pub jti: &'a str,
    /// Signed CRM observation.
    pub sibling_policy_epoch: u64,
    /// Server-generated request correlation.
    pub correlation_id: &'a CommandReceiptId,
}
