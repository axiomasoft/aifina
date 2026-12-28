//! Thin AiFina facade over [`erp_sdk_authz::boundary_abac`], preserving legacy `"aifina.*"` error codes.

use aifina_core::ProblemDetails;
use serde_json::Value;

pub use erp_sdk_authz::boundary_abac::{AbacCondition, AbacContext, FORBIDDEN_BOUNDARY_KEYS};

fn remap_namespace(mut pd: ProblemDetails) -> ProblemDetails {
    if let Some(rest) = pd.code.strip_prefix("axioma.") {
        pd.code = format!("aifina.{rest}");
    }
    pd
}

/// Recursive `Boundary-Free Payload Law` validator delegating to [`erp_sdk_authz::BoundaryFreePayloadValidator`].
pub struct BoundaryFreePayloadValidator;

impl BoundaryFreePayloadValidator {
    /// True for a server-owned authority or delegation argument.
    #[must_use]
    pub fn is_context_arg(key: &str) -> bool {
        erp_sdk_authz::BoundaryFreePayloadValidator::is_context_arg(key)
    }

    /// Returns `true` for the named ecosystem/switch seam exceptions.
    #[must_use]
    pub fn is_exempt_route(method: &str, path: &str) -> bool {
        erp_sdk_authz::BoundaryFreePayloadValidator::is_exempt_route(method, path)
    }

    /// Recursively checks JSON objects and arrays at arbitrary nesting depth.
    pub fn validate_json(value: &Value, path_prefix: &str) -> Result<(), ProblemDetails> {
        erp_sdk_authz::BoundaryFreePayloadValidator::validate_json(value, path_prefix)
            .map_err(remap_namespace)
    }

    /// Checks URL query parameters for forbidden boundary keys after strict percent-decoding.
    pub fn validate_query(raw_query: Option<&str>) -> Result<(), ProblemDetails> {
        erp_sdk_authz::BoundaryFreePayloadValidator::validate_query(raw_query)
            .map_err(remap_namespace)
    }
}
