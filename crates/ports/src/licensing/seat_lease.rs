//! Transaction-scoped floating seats. The host supplies verified tenant and principal identity.
use crate::BoxFuture;
use aifina_core::{PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

/// Execution surface, independent of the product.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum ClientKind {
    /// Native desktop session.
    FlutterDesktop,
    /// Native mobile session.
    FlutterMobile,
    /// One browser profile.
    WebBrowser,
    /// Dedicated kiosk.
    KioskPos,
}

/// A stable client slot. Principal and tenant come from authentication.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AcquireSeatRequest {
    /// Product requested from the host.
    pub product_code: String,
    /// Stable per-profile or OS session identifier.
    pub execution_context_id: String,
    /// Client surface.
    pub client_kind: ClientKind,
}

/// Opaque capability returned to the holder. Never put this in an event or log.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SeatLeaseGrant {
    /// Registered lse identifier.
    #[cfg_attr(feature="openapi",schema(value_type=String))]
    pub lease_id: PrefixedUlid,
    /// Token rotated on takeover.
    pub lease_token: String,
    /// Monotonic holder generation.
    pub fencing_seq: i64,
    /// Signed entitlement generation.
    pub pool_epoch: i64,
    /// Routing generation.
    pub placement_epoch: i64,
    /// Seconds between renewals, including jitter.
    pub heartbeat_after_sec: u8,
    /// Database expiry time.
    pub expires_at_secs: i64,
}

/// Public occupancy record without bearer material.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatSummary {
    /// Registered lease ID.
    pub lease_id: String,
    /// Client surface.
    pub client_kind: String,
    /// Exclusive expiry.
    pub expires_at_secs: i64,
}

/// Admission errors carry the same RFC 9457 code on all transports.
pub type SeatLeaseError = ProblemDetails;
/// Asynchronous result tied to the caller's transaction.
pub type SeatResult<'a, T> = BoxFuture<'a, Result<T, SeatLeaseError>>;
/// A host binds this object to the verified principal, tenant, instance and open transaction.
pub trait SeatLeasePort: Send + Sync {
    /// Reserve or take over a slot.
    fn acquire_seat(&mut self, req: AcquireSeatRequest) -> SeatResult<'_, SeatLeaseGrant>;
    /// Renew without serializing on the pool.
    fn heartbeat_seat(&mut self, grant: SeatLeaseGrant) -> SeatResult<'_, SeatLeaseGrant>;
    /// Release only the current generation.
    fn release_seat(&mut self, grant: SeatLeaseGrant) -> SeatResult<'_, ()>;
    /// Validate lease_id, fencing_seq, pool_epoch and placement_epoch under row locks.
    fn verify_write_admission<'a>(&'a mut self, grant: &'a SeatLeaseGrant) -> SeatResult<'a, ()>;
    /// List unexpired holders.
    fn list_active_seats(&mut self) -> SeatResult<'_, Vec<SeatSummary>>;
    /// Revoke write access while retaining the local draft grace window.
    fn force_evict_seat(&mut self, lease_id: PrefixedUlid) -> SeatResult<'_, ()>;
}

/// Boundary for a future platform-specific probe.
pub trait HwProbePort: Send + Sync {
    /// Return hardware trait digests only.
    fn trait_digests(&self) -> SeatResult<'_, Vec<String>>;
}
