//! AiFina 2.0 Platform Module — B2B2C Partner Outsourcer Conveyor,
//! Sub-Second `staff_epoch` Revocation, Zero-Fan-Out `cp_partner_client_radar`,
//! 1-Click `Client Handover` Saga, and `DTCG 2025.10 oklch` White-Label Compiler.
//!
//! Strictly `#![forbid(unsafe_code)]`, canonical RFC 8785 JCS on all external seams,
//! and zero `f32`/`f64` in money, conveyor, radar, and handover paths.

#![forbid(unsafe_code)]

pub mod assertion;
pub mod client_handover;
pub mod conveyor;
pub mod epoch_cache;
pub mod oklch_brand_compiler;
pub mod radar_projector;
pub mod staff_epoch_revoker;

use aifina_core::ProblemDetails;
use thiserror::Error;

/// Domain and port error type for `aifina-partners`.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PartnerError {
    /// Partner staff member or firm or grant was revoked or epoch is stale.
    #[error("partner staff or mandate revoked: {0}")]
    Revoked(String),

    /// Partner assertion signature, keyId, TTL (> 45s), or payload is invalid or expired.
    #[error("invalid or expired partner assertion: {0}")]
    InvalidAssertion(String),

    /// Conveyor lane or role isolation violation (e.g. `BANK_OPERATOR` accessing `is_sensitive`).
    #[error("conveyor lane permission denied: {0}")]
    LanePermissionDenied(String),

    /// Art. 86 NK RF tax hygiene cross-INN batch prohibition (`SOD-08`).
    #[error("tax hygiene cross-INN batch ban (SOD-08): {0}")]
    TaxHygieneCrossInnBan(String),

    /// Client handover precondition or authorization failure.
    #[error("client handover rejected: {0}")]
    HandoverRejected(String),

    /// In-flight confirmation token invalidated by `engagement_epoch` bump (HTTP 409).
    #[error("stale engagement_epoch on in-flight token: {0}")]
    StaleEngagementConflict(String),

    /// Brand color compilation or DTCG validation failure.
    #[error("brand compilation error: {0}")]
    InvalidBrandToken(String),

    /// Control Plane or Data Plane backend error (fail-closed).
    #[error("partner backend unavailable: {0}")]
    Backend(String),
}

impl PartnerError {
    /// Maps a [`PartnerError`] to canonical RFC 9457 [`ProblemDetails`].
    #[must_use]
    pub fn to_problem_details(&self) -> ProblemDetails {
        match self {
            Self::Revoked(msg) => {
                ProblemDetails::from_code("aifina.auth.partner_staff_revoked", msg)
            }
            Self::InvalidAssertion(msg) => {
                ProblemDetails::from_code("aifina.auth.unauthenticated", msg).with_status(401)
            }
            Self::LanePermissionDenied(msg) => {
                ProblemDetails::from_code("aifina.auth.permission_denied", msg).with_status(403)
            }
            Self::TaxHygieneCrossInnBan(msg) => {
                ProblemDetails::from_code("aifina.auth.tax_hygiene_cross_inn_ban", msg)
                    .with_status(403)
            }
            Self::HandoverRejected(msg) => {
                ProblemDetails::from_code("aifina.auth.permission_denied", msg).with_status(403)
            }
            Self::StaleEngagementConflict(msg) => {
                ProblemDetails::from_code("aifina.state.conflict", msg).with_status(409)
            }
            Self::InvalidBrandToken(msg) => {
                ProblemDetails::from_code("aifina.validation.invalid_payload", msg).with_status(422)
            }
            Self::Backend(msg) => {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", msg).with_status(503)
            }
        }
    }
}
