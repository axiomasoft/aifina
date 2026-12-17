//! Give the authenticated test client its current seat on HTTP requests.
use crate::seat_client as client;
use aifina_core::TenantCtx;
use aifina_store_pg::PlacementRouter;
use axum::{Router, extract::Request, http::HeaderValue};
use std::sync::Arc;

// A client using HTTP and the command port in one session shares a seat.
tokio::task_local! {
    pub(crate) static SESSION: aifina_ports::licensing::seat_lease::SeatLeaseGrant;
}

pub(crate) async fn client(
    router: Arc<PlacementRouter>,
    ctx: &TenantCtx,
    app: Router,
) -> Result<Router, String> {
    let seat = match SESSION.try_with(Clone::clone) {
        Ok(grant) => grant,
        Err(_) => client::connect(router, ctx)
            .await
            .map_err(|e| e.to_string())?,
    };
    let value = aifina_core::canonicalize_jcs_string(&seat).map_err(|e| e.to_string())?;
    let header = HeaderValue::from_str(&value).map_err(|e| e.to_string())?;
    Ok(
        app.layer(axum::middleware::map_request(move |mut req: Request| {
            req.headers_mut()
                .entry("x-seat-grant")
                .or_insert_with(|| header.clone());
            async move { req }
        })),
    )
}
