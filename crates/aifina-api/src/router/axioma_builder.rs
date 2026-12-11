//! Composable `AxiomaRouterBuilder` over `utoipa_axum::router::OpenApiRouter`
//! (`.merge()` / `.nest()` + `split_for_parts()`) preserving the normative 9-barrier Tower order
//! (`IdempotencyReplayProbe` strictly before `KillSwitchAndLicenseGate`).

use std::sync::Arc;

use axum::Router;
use axum::middleware::from_fn_with_state;
use utoipa::OpenApi;
use utoipa::openapi::OpenApi as OpenApiSpec;
use utoipa_axum::router::OpenApiRouter;

use crate::middleware::{FencedWriteRetryLayer, nine_barrier_pipeline};
use crate::openapi::AifinaOpenApi;
use crate::router::ApiState;

/// Normative 9-barrier execution order enforced by [`AxiomaRouterBuilder::finish`].
///
/// Barrier 6 (`IdempotencyReplayProbe`) MUST strictly precede Barrier 7 (`KillSwitchAndLicenseGate`)
/// so previously committed idempotent receipts replay deterministically even during license expiry
/// or kill-switch drain.
pub const NINE_BARRIER_ORDER: [&str; 9] = [
    "1_RequestIdAndTrace",
    "2_DeadlineAndBodyCap",
    "3_AuthAndSiblingOrWireSignature",
    "4_PlacementEpochAndRateLimit",
    "5_BoundaryFreePayloadAndJsonStrict",
    "6_IdempotencyReplayProbe",
    "7_KillSwitchAndLicenseGate",
    "8_PdpAnd8GucRlsPrologue",
    "9_TaxHygieneArt86AndHandler",
];

/// Composable HTTP + OpenAPI 3.1 router builder using `utoipa-axum` `.merge()` / `.nest()`
/// and `.split_for_parts()`.
pub struct AxiomaRouterBuilder {
    inner: OpenApiRouter<Arc<ApiState>>,
}

impl AxiomaRouterBuilder {
    /// Starts a new [`AxiomaRouterBuilder`] seeded with the canonical [`AifinaOpenApi`] skeleton.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: OpenApiRouter::with_openapi(AifinaOpenApi::openapi()),
        }
    }

    /// Merges a composable per-crate or per-domain [`OpenApiRouter`] into the top-level router.
    #[must_use]
    pub fn merge_openapi(mut self, module_router: OpenApiRouter<Arc<ApiState>>) -> Self {
        self.inner = self.inner.merge(module_router);
        self
    }

    /// Nests a composable per-crate or per-domain [`OpenApiRouter`] under `path_prefix`.
    #[must_use]
    pub fn nest_openapi(
        mut self,
        path_prefix: &str,
        module_router: OpenApiRouter<Arc<ApiState>>,
    ) -> Self {
        self.inner = self.inner.nest(path_prefix, module_router);
        self
    }

    /// Merges a plain Axum sub-router into the composed [`OpenApiRouter`].
    #[must_use]
    pub fn merge_axum(mut self, sub: Router<Arc<ApiState>>) -> Self {
        self.inner = self.inner.merge(OpenApiRouter::from(sub));
        self
    }

    /// Splits the composed [`OpenApiRouter`] via `split_for_parts()` and binds the strictly ordered
    /// 9-barrier Tower middleware stack (`nine_barrier_pipeline` inside `FencedWriteRetryLayer`).
    pub fn finish(self, state: Arc<ApiState>) -> (Router, OpenApiSpec) {
        let (axum_router, openapi_spec) = self.inner.split_for_parts();
        let layered = axum_router
            .layer(from_fn_with_state(
                Arc::clone(&state),
                nine_barrier_pipeline,
            ))
            .layer(FencedWriteRetryLayer::new(Arc::clone(&state)))
            .with_state(state);
        (layered, openapi_spec)
    }
}

impl Default for AxiomaRouterBuilder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use tokio_util::sync::CancellationToken;

    #[test]
    fn nine_barrier_order_keeps_idempotency_probe_before_killswitch_and_license_gate() {
        let idem_pos = NINE_BARRIER_ORDER
            .iter()
            .position(|b| *b == "6_IdempotencyReplayProbe");
        let ks_pos = NINE_BARRIER_ORDER
            .iter()
            .position(|b| *b == "7_KillSwitchAndLicenseGate");
        assert!(idem_pos.is_some() && ks_pos.is_some());
        assert!(idem_pos < ks_pos);
    }

    #[test]
    fn axioma_router_builder_merges_nests_and_splits_openapi_parts() {
        let state = ApiState::new(crate::ApiConfig::default(), CancellationToken::new());
        let nested = OpenApiRouter::from(
            Router::<Arc<ApiState>>::new().route("/ping", get(|| async { "pong" })),
        );
        let (_router, spec) = AxiomaRouterBuilder::new()
            .nest_openapi("/api/v1/ext-test", nested)
            .finish(Arc::new(state));
        assert!(
            !spec.paths.paths.is_empty(),
            "split_for_parts() must preserve OpenAPI paths"
        );
    }
}
