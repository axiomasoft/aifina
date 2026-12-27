//! Standard Webhooks 1.0 receiver and receipt re-read endpoint for sibling session revocation.

use aifina_bridges::sibling::revocation::{
    HEADER_PROXYMA_PROFILE, HEADER_WEBHOOK_ID, HEADER_WEBHOOK_SIGNATURE, HEADER_WEBHOOK_TIMESTAMP,
    RevocationStatus, SESSION_REVOKED_WEBHOOK_PATH, WebhookHeaders,
};
use aifina_core::{CommandReceiptId, ProblemDetails};
use axum::body::Body;
use axum::http::{HeaderMap, Method, Response, StatusCode};

use crate::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response};

fn extract_headers(headers: &HeaderMap) -> WebhookHeaders<'_> {
    let get = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    WebhookHeaders {
        profile: get(HEADER_PROXYMA_PROFILE),
        webhook_id: get(HEADER_WEBHOOK_ID),
        webhook_timestamp: get(HEADER_WEBHOOK_TIMESTAMP),
        webhook_signature: get(HEADER_WEBHOOK_SIGNATURE),
    }
}

fn method_not_allowed(path: &str, correlation_id: &CommandReceiptId) -> Response<Body> {
    jcs_problem_response(
        &ProblemDetails::from_code(
            "aifina.http.method_not_allowed",
            "method not allowed on revocation webhook route",
        )
        .with_status(405)
        .with_instance(path)
        .with_correlation_id(correlation_id.to_string()),
    )
}

/// Handles incoming `POST` deliveries and `GET /{eventId}` receipt reads strictly outside `CommandBus`.
///
/// Returns `None` for any path outside `SESSION_REVOKED_WEBHOOK_PATH`.
pub(crate) fn handle_if_revocation_route(
    state: &ApiState,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
    raw_body: &[u8],
    correlation_id: &CommandReceiptId,
    now_secs: i64,
) -> Option<Response<Body>> {
    if path == SESSION_REVOKED_WEBHOOK_PATH {
        if *method != Method::POST {
            return Some(method_not_allowed(path, correlation_id));
        }
        let wh = extract_headers(headers);
        return match state
            .sibling
            .revocation_state
            .receive_and_apply(wh, raw_body, now_secs)
        {
            Ok(receipt) => {
                if receipt.status == RevocationStatus::Applied {
                    state.close_revoked_sibling_sessions(&receipt.account_id);
                }
                tracing::info!(
                    %correlation_id,
                    event_id = %receipt.event_id,
                    status = ?receipt.status,
                    duplicate = receipt.duplicate,
                    affected_grants = receipt.affected_grants,
                    preserved_newer_grants = receipt.preserved_newer_grants,
                    "Sibling revocation webhook processed"
                );
                Some(jcs_json_response(StatusCode::OK, &receipt, &[]))
            }
            Err(problem) => Some(jcs_problem_response(
                &problem
                    .with_instance(path)
                    .with_correlation_id(correlation_id.to_string()),
            )),
        };
    }

    let prefix = format!("{SESSION_REVOKED_WEBHOOK_PATH}/");
    let event_id = path.strip_prefix(&prefix)?;
    if event_id.is_empty() || event_id.contains('/') || event_id == "." || event_id == ".." {
        return Some(jcs_problem_response(
            &ProblemDetails::from_code("aifina.http.not_found", "invalid revocation event path")
                .with_status(404)
                .with_instance(path)
                .with_correlation_id(correlation_id.to_string()),
        ));
    }
    if *method != Method::GET {
        return Some(method_not_allowed(path, correlation_id));
    }
    let wh = extract_headers(headers);
    match state
        .sibling
        .revocation_state
        .read_receipt(wh, event_id, now_secs)
    {
        Ok(receipt) => Some(jcs_json_response(StatusCode::OK, &receipt, &[])),
        Err(problem) => Some(jcs_problem_response(
            &problem
                .with_instance(path)
                .with_correlation_id(correlation_id.to_string()),
        )),
    }
}
