//! Composable per-domain `OpenApiRouter` modules merged by [`crate::router::AxiomaRouterBuilder`].

use std::sync::Arc;

use axum::Router;
use axum::routing::{any, get, head, post};
use utoipa_axum::router::OpenApiRouter;

use super::ApiState;
use super::endpoints::{
    handle_healthz, handle_issue_ws_ticket, handle_mcp_v1, handle_openapi_json, handle_org_current,
    handle_org_switch, handle_post_manual_memo, handle_readyz, handle_red_storno,
    handle_ws_intents,
};
use super::forecast;
use super::payments::{
    handle_batch_sign_payments, handle_finbridge_wakeup, handle_push_payment_draft,
    handle_submit_statutory_report,
};

/// System probes, OpenAPI 3.1 contract, discovery, and stateless MCP `/mcp/v1`.
pub(super) fn system_router() -> OpenApiRouter<Arc<ApiState>> {
    OpenApiRouter::from(
        Router::new()
            .merge(crate::ax_discovery::routes())
            .route("/healthz", get(handle_healthz))
            .route("/readyz", get(handle_readyz))
            .route("/api/v1/openapi.json", get(handle_openapi_json))
            .route("/mcp/v1", any(handle_mcp_v1))
            .route("/api/v1/ai/mcp", post(crate::mcp::app::app_mcp))
            .route(
                "/api/v1/ai/runs/{id}/cancel",
                post(crate::mcp::app::cancel_ai_run),
            )
            .route(
                "/api/v1/assistant/report",
                post(crate::mcp::services::direct_report),
            ),
    )
}

/// Organization topology, personas, WebSocket intents, partners, and 152-FZ PII vault.
pub(super) fn org_and_personas_router() -> OpenApiRouter<Arc<ApiState>> {
    OpenApiRouter::from(
        Router::new()
            .route(
                "/api/v1/auth/bff/session",
                post(super::bff_auth::handle_bff_create_session),
            )
            .route(
                "/api/v1/auth/bff/logout",
                post(super::bff_auth::handle_bff_logout),
            )
            .route("/api/v1/personas/ws-ticket", post(handle_issue_ws_ticket))
            .route("/ws/v1/intents", get(handle_ws_intents))
            .route("/api/v1/org/current", get(handle_org_current))
            .route("/api/v1/org/switch", post(handle_org_switch))
            .merge(crate::routes::partner::partner_router())
            .merge(crate::routes::org_archive::router())
            .merge(crate::routes::personas::personas_router())
            .merge(crate::routes::admin_access::router())
            .merge(crate::routes::pii_vault::pii_vault_router()),
    )
}

/// Core accounting ledger, reports, analytics, primary docs, assets, FX, and month-close.
pub(super) fn ledger_and_docs_router() -> OpenApiRouter<Arc<ApiState>> {
    OpenApiRouter::from(
        Router::new()
            .route(
                "/api/v1/ledger/manual-operations",
                post(handle_post_manual_memo),
            )
            .route(
                "/api/v1/ledger/entries/{entryId}/red-storno",
                post(handle_red_storno),
            )
            .route(
                "/api/v1/reports/export/reconciliation",
                post(crate::routes::reports::reconciliation),
            )
            .route("/api/v1/reports/query", post(crate::routes::reports::query))
            .route(
                "/api/v1/reports/export/pdf",
                post(crate::routes::reports::pdf),
            )
            .route(
                "/api/v1/reports/export/xlsx",
                post(crate::routes::reports::xlsx),
            )
            .route(
                "/api/v1/ui/screens/ledger.manual_memo",
                get(crate::routes::analytics::account_screen),
            )
            .route(
                "/api/v1/ui/form-preview",
                post(crate::routes::analytics::form_preview).layer(axum::Extension(Arc::new(
                    crate::routes::analytics::FormSessions::default(),
                ))),
            )
            .route(
                "/api/v1/analytics/grid-window",
                post(crate::routes::analytics::grid_window).layer(axum::Extension(Arc::new(
                    crate::routes::analytics::GridSessions::default(),
                ))),
            )
            .route(
                "/api/v1/analytics/query",
                post(crate::routes::analytics::query),
            )
            .route(
                "/api/v1/analytics/logistics-variance",
                post(crate::routes::analytics::logistics_variance),
            )
            .merge(crate::adapters::fx::router())
            .merge(crate::adapters::month_close::router())
            .merge(crate::routes::assets::router())
            .merge(crate::routes::inventory::router())
            .merge(crate::routes::hr_pii::router())
            .merge(crate::routes::primary_docs::router()),
    )
}

/// Banking, acquiring, treasury forecasting, scenario planning, and FinBridge wakeup.
pub(super) fn treasury_and_banking_router() -> OpenApiRouter<Arc<ApiState>> {
    OpenApiRouter::from(
        Router::new()
            .route(
                "/api/v1/bank/payment-orders/batch-sign",
                post(handle_batch_sign_payments),
            )
            .route(
                "/api/v1/bank/payment-orders/{orderId}/push-draft",
                post(handle_push_payment_draft),
            )
            .route(
                "/api/v1/seams/finbridge/wakeup",
                post(handle_finbridge_wakeup),
            )
            .route(
                "/api/v1/treasury/forecast",
                get(forecast::read).post(forecast::generate),
            )
            .route(
                "/api/v1/treasury/forecast/day-composition",
                get(forecast::day_composition),
            )
            .merge(crate::routes::bank_connections::router())
            .merge(crate::routes::bank_payment_orders::router())
            .merge(crate::routes::bank_statements::router())
            .merge(crate::routes::scenario::router())
            .merge(crate::routes::bank_acquiring::router())
            .merge(crate::routes::action_results::router())
            .merge(crate::routes::treasury::router()),
    )
}

/// Tax regcontent, returns, EDO, UKEP, and statutory delivery routes.
pub(super) fn tax_and_compliance_router() -> OpenApiRouter<Arc<ApiState>> {
    OpenApiRouter::from(
        Router::new()
            .route(
                "/api/v1/statutory/reports/submit",
                post(handle_submit_statutory_report),
            )
            .merge(crate::routes::tax_regcontent::router())
            .merge(crate::routes::tax_returns::router())
            .merge(crate::routes::edo::router())
            .merge(crate::routes::ukep::router())
            .merge(crate::routes::statutory_delivery::router()),
    )
}

/// Resumable HMAC CAS uploads, offline delta sync, and DR writer authority claim.
pub(super) fn sync_and_cas_router() -> OpenApiRouter<Arc<ApiState>> {
    OpenApiRouter::from(
        Router::new()
            .route(
                "/api/v1/cas/uploads",
                post(crate::cas_sync_routes::handle_cas_init_upload),
            )
            .route(
                "/api/v1/cas/uploads/{uploadId}",
                head(crate::cas_sync_routes::handle_cas_head_upload)
                    .patch(crate::cas_sync_routes::handle_cas_patch_chunk),
            )
            .route(
                "/api/v1/cas/{blobId}",
                get(crate::cas_sync_routes::handle_cas_get_blob),
            )
            .route(
                "/api/v1/sync/deltas",
                get(crate::cas_sync_routes::handle_sync_pull_deltas),
            )
            .route(
                "/api/v1/sync/push",
                post(crate::cas_sync_routes::handle_sync_push),
            )
            .route(
                "/api/v1/authority/claim-dr-writer",
                post(crate::cas_sync_routes::handle_claim_dr_writer),
            ),
    )
}

/// Platform entitlements, Studio, metadata, RegHub, sibling bridges, and industry verticals.
pub(super) fn platform_and_verticals_router() -> OpenApiRouter<Arc<ApiState>> {
    OpenApiRouter::from(
        Router::new()
            .route(
                crate::routes::procurement::PATH,
                post(crate::routes::procurement::import),
            )
            .route(
                crate::routes::attendance::PATH,
                post(crate::routes::attendance::import),
            )
            .merge(crate::routes::sibling_deals::router())
            .merge(crate::routes::federated_reads::router())
            .merge(crate::routes::entitlements::entitlements_router())
            .merge(crate::adapters::metadata::router())
            .merge(crate::routes::ui_schema::router())
            .merge(crate::routes::sdk_extensions::router())
            .merge(crate::routes::studio::router())
            .merge(crate::routes::catering::router())
            .merge(crate::routes::construction::router())
            .merge(crate::routes::holding::router())
            .merge(crate::routes::reghub::router()),
    )
}
