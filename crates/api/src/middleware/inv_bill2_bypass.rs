//! Only router identities can defer a license decision to the statutory command transaction.
use axum::{
    extract::{MatchedPath, Request},
    http::Method,
};
use aifina_ports::licensing::seat_lease::SeatLeaseGrant;

pub(crate) fn exempt(req: &Request) -> bool {
    let Some(route) = req.extensions().get::<MatchedPath>() else {
        return false;
    };
    matches!(*req.method(), Method::GET | Method::HEAD)
        || (*req.method() == Method::POST
            && (super::is_export_route(route.as_str())
                || matches!(
                    route.as_str(),
                    "/api/v1/auth/bff/logout"
                        | "/api/v1/ledger/month-close/run"
                        | "/api/v1/docs/primary/{docId}/render-pdf"
                        | "/api/v1/reports/query"
                        | "/api/v1/reports/semantic/query"
                        | "/api/v1/reports/semantic/describe"
                        | "/api/v1/assistant/report"
                        | "/api/v1/reports/fls-ledger"
                        | "/api/v1/analytics/query"
                        | "/api/v1/migration/mode/export-snapshot"
                        | "/api/v1/licensing/seats/release"
                        | "/api/v1/licensing/seats/evict"
                        | "/api/v1/org/archive/exports"
                        | "/api/v1/org/archive/exports/{exportId}/revoke"
                        | "/api/v1/org/archive/exports/{exportId}/reauthorize"
                        | "/api/v1/org/archive/exports/{exportId}/close"
                )))
}

pub(crate) fn grant(req: &Request) -> Option<SeatLeaseGrant> {
    let bytes = req.headers().get("x-seat-grant")?.as_bytes();
    aifina_core::scan_json_strict(bytes).ok()?;
    serde_json::from_slice(bytes).ok()
}

pub(super) fn seat_route(route_template: &str) -> bool {
    matches!(
        route_template,
        "/api/v1/licensing/seats/acquire"
            | "/api/v1/licensing/seats/release"
            | "/api/v1/licensing/seats/heartbeat"
            | "/api/v1/licensing/seats/evict"
    )
}
