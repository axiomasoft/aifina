//! Sibling launch admission and deal projections (thin Layer-1 adapter over
//! `erp_sdk_integrations::sibling`).
pub mod advance_lock;
#[cfg(test)]
mod advance_lock_smoke;
pub mod attendance;
pub mod deal;
mod launch;
pub mod revocation;
pub mod saga;
pub mod settlement_v2;

pub use erp_sdk_integrations::sibling::{
    Claim, Identity, Placement, Principal, RETENTION_MS, SIBLING_TOKEN_HEADER, SiblingJwsHeader,
    default_external_system, denied, invalid, replayed, resolve_unique_placement, unavailable,
    uuid_v7, verify_principal_and_staff_epoch,
};
use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx};
pub use launch::*;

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
