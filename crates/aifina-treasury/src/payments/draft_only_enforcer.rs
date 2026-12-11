//! Last pure check of a provider path and body before draft transport.
use aifina_core::{canonicalize_jcs_bytes, scan_json_strict};
use serde_json::Value;
use thiserror::Error;

/// The two provider-side states permitted for unsigned uploads.
#[derive(Clone, Copy, Debug)]
pub enum DraftStatus {
    /// Awaits a signature outside AiFina.
    ForSign,
    /// Created in the bank's draft queue.
    Created,
}

impl DraftStatus {
    /// Provider wire value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ForSign => "for-sign",
            Self::Created => "CREATED",
        }
    }
}

/// A draft cannot leave the application if its path or body permits execution.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum DraftEgressError {
    /// The endpoint is ambiguous or performs an execution action.
    #[error("invalid draft endpoint")]
    Endpoint,
    /// A signed or auto-executing payload was supplied.
    #[error("signature or execution instruction in payment draft")]
    Execution,
    /// The provider body must be an unambiguous JSON object.
    #[error("invalid payment draft JSON")]
    Payload,
}

/// Converts provider JSON into the canonical, unsigned bytes to send.
pub struct DraftOnlyEgressEnforcer;

impl DraftOnlyEgressEnforcer {
    /// Accept an origin-relative API path and force the provider's draft status.
    pub fn prepare(
        path: &str,
        body: &[u8],
        status: DraftStatus,
    ) -> Result<Vec<u8>, DraftEgressError> {
        let segments = path.strip_prefix('/').ok_or(DraftEgressError::Endpoint)?;
        for segment in segments.split('/').filter(|_| !segments.is_empty()) {
            if segment.is_empty()
                || matches!(segment, "." | "..")
                || !segment
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
                || ["sign", "execute", "confirm-otp"]
                    .iter()
                    .any(|ban| segment.eq_ignore_ascii_case(ban))
            {
                return Err(DraftEgressError::Endpoint);
            }
        }
        scan_json_strict(body).map_err(|_| DraftEgressError::Payload)?;
        let mut payload: Value =
            serde_json::from_slice(body).map_err(|_| DraftEgressError::Payload)?;
        if contains_execution(&payload) {
            return Err(DraftEgressError::Execution);
        }
        let fields = payload.as_object_mut().ok_or(DraftEgressError::Payload)?;
        fields.insert("status".into(), Value::from(status.as_str()));
        canonicalize_jcs_bytes(&payload).map_err(|_| DraftEgressError::Payload)
    }
}

fn contains_execution(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().any(contains_execution),
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            matches!(
                key.as_str(),
                "digestSignatures" | "cmsSignature" | "cadesBes"
            ) || (key == "autoExecute" && value != &Value::Bool(false))
                || contains_execution(value)
        }),
        _ => false,
    }
}
