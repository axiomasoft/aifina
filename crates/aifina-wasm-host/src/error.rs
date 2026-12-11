//! RFC 9457 error types for `aifina-wasm-host` (`urn:aifina:problem:wasm:*` + `hint`).

use serde::Serialize;

use crate::executor::ExecutionProfile;

/// Structured RFC 9457 error returned by WASM execution with attached [`ExecutionProfile`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmProblemDetails {
    /// RFC 9457 `type` URN (`urn:aifina:problem:wasm:*`).
    #[serde(rename = "type")]
    pub problem_type: &'static str,
    /// Canonical machine code (`aifina.wasm.*`).
    pub code: &'static str,
    /// Short title.
    pub title: &'static str,
    /// HTTP status (`422` or `503`).
    pub status: u16,
    /// Whether retrying with the same `Idempotency-Key` is appropriate.
    pub retryable: bool,
    /// Detailed explanation.
    pub detail: String,
    /// Actionable remediation hint for developers and AI agents.
    pub hint: String,
    /// Execution resource telemetry.
    pub profile: ExecutionProfile,
}

impl std::fmt::Display for WasmProblemDetails {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{} {}] {}", self.status, self.code, self.detail)
    }
}

impl std::error::Error for WasmProblemDetails {}

impl WasmProblemDetails {
    /// Converts this WASM execution problem into a canonical RFC 9457 [`aifina_core::ProblemDetails`].
    #[must_use]
    pub fn into_problem_details(self) -> aifina_core::ProblemDetails {
        aifina_core::ProblemDetails::from_code(self.code, self.detail)
            .with_status(self.status)
            .with_retryable(self.retryable)
            .with_hint(self.hint)
    }
}

/// Top-level runtime initialization or policy error for `aifina-wasm-host`.
#[derive(Debug, thiserror::Error)]
pub enum WasmHostError {
    /// Failed to initialize hardened Wasmtime engine or background epoch ticker.
    #[error("WASM host initialization failed: {0}")]
    Init(String),
    /// Static `wasmparser` policy violation.
    #[error("WASM policy violation: {0}")]
    Policy(#[from] crate::policy::PolicyViolation),
    /// AOT `.cwasm` verification or compilation failure.
    #[error("AOT cache error: {0}")]
    Aot(#[from] crate::aot_cache::AotError),
}
