//! Allowlisted downstream resources and delivery envelope shared by payroll hosts.

use aifina_core::{ActorId, PrefixedUlid};
use aifina_ports::{EgressHttpMethod, EgressRequest};
use serde::{Deserialize, Serialize};

/// Receipt verification resource prefix.
pub const NPD_RECEIPTS: &str = "https://lknpd.nalog.ru/api/v1/receipt/";
/// Signed EFS-1 submission resource.
pub const EFS1_SUBMIT: &str = "https://sfr.gov.ru/api/v1/efs1/submit";

/// Provider identifier occupying exactly one URL path segment.
pub fn valid_receipt_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SignedSubmission {
    pub(super) actor_id: ActorId,
    pub(super) efs1_id: PrefixedUlid,
    pub(super) xml_vaulter_ref: String,
}

fn matches_submission(request: &EgressRequest) -> bool {
    let Some(body) = request.body_bytes.as_deref() else {
        return false;
    };
    let Ok(s) = serde_json::from_slice::<SignedSubmission>(body) else {
        return false;
    };
    s.efs1_id.prefix() == "efs"
        && !s.xml_vaulter_ref.trim().is_empty()
        && request.headers.len() == 1
        && request.headers.get("Idempotency-Key")
            == Some(&format!("{}/{}", request.org_id, s.efs1_id))
}

/// Verify connector, method, URI and outbound headers before forwarding to the gateway.
pub fn allows(request: &EgressRequest) -> bool {
    if request.enforce_draft_only_payload_guard {
        return false;
    }
    match (request.connector_key.as_str(), request.method) {
        ("fns_npd", EgressHttpMethod::Get) => {
            request
                .target_uri
                .strip_prefix(NPD_RECEIPTS)
                .is_some_and(valid_receipt_id)
                && request.headers.is_empty()
                && request.body_bytes.is_none()
        }
        ("sfr_efs1", EgressHttpMethod::Post) => {
            request.target_uri == EFS1_SUBMIT && matches_submission(request)
        }
        _ => false,
    }
}
