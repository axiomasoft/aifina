//! A test client logs into an actual license pool.
use super::{journal_host, seat};
#[path = "licensed_bus.rs"]
pub(crate) mod license;

use aifina_core::{ProblemDetails, SessionId, TenantCtx};
use aifina_ports::licensing::seat_lease::SeatLeaseGrant;
use aifina_store_pg::{PgCommandBus, PlacementRouter};
use std::sync::Arc;

/// A separate test client has its own execution context. Concurrent writers
/// on that client share its grant and race inside the actual business transaction.
pub(crate) async fn connect(
    router: Arc<PlacementRouter>,
    c: &TenantCtx,
) -> Result<SeatLeaseGrant, ProblemDetails> {
    let setup = |e: String| ProblemDetails::from_code("aifina.infra.upstream_unavailable", e);
    let store = license::entitlements(router.clone()).map_err(setup)?;
    let diag = store
        .diagnose_for_org(c, jiff::Timestamp::now().as_second())
        .await?;
    let bus = license::licensed_bus(PgCommandBus::new(router.clone(), Arc::default()), router)
        .map_err(setup)?;
    if diag.account_id.is_none() {
        let admin = TenantCtx {
            active_role_id: "org_admin".into(),
            ..c.clone()
        };
        license::activate_license(&bus, &admin, 1)
            .await
            .map_err(setup)?;
    }
    let client = TenantCtx {
        session_id: SessionId::generate(),
        ..c.clone()
    };
    seat::acquire(&bus, &client).await
}
