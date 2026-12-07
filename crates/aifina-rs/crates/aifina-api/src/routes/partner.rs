//! B2B2C Partner Outsourcer routes (`/api/v1/partner/*`, P2.7).
//!
//! Submodules:
//! - `staff`: instant `< 1s` staff revocation (`POST /api/v1/partner/staff/{staffId}/revoke-instant`),
//!   context-switch PureEdDSA assertion issuance (`POST /api/v1/partner/assertions/issue`),
//!   and Art. 86 NK RF `SOD-08` batch tax-sign guard (`POST /api/v1/partner/tax/batch-sign`).
//! - `radar`: zero-fan-out `cp_partner_client_radar` board (`GET /api/v1/partner/radar`).
//! - `handover`: 1-click non-blocking `Client Handover` (`POST /api/v1/partner/clients/{clientOrgId}/handover`).
//! - `theme`: `DTCG 2025.10 oklch` white-label theme (`GET`/`PUT /api/v1/partner/whitelabel/theme`).

pub mod handover;
pub mod radar;
pub mod staff;
pub mod theme;

use std::sync::Arc;

use axum::Router;

use crate::router::ApiState;

/// Mounts all `/api/v1/partner/*` routes onto `aifina-api` router.
pub fn partner_router() -> Router<Arc<ApiState>> {
    Router::new()
        .merge(staff::staff_router())
        .merge(radar::radar_router())
        .merge(handover::handover_router())
        .merge(theme::theme_router())
}
