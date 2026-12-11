//! GA release qualification, reproducible build verification, and SBOM/license auditing.
#![forbid(unsafe_code)]

pub mod adapters;
pub mod application;
pub mod domain;
pub mod ports;

use aifina_core::ProblemDetails;
use thiserror::Error;

pub use aifina_ci::{
    EXIT_CANARY_SILENT_FAILURE, EXIT_INVALID_CLI_OR_DAG, EXIT_ZERO_SKIP_VIOLATION,
};

/// Exit code when Git 13-phase ancestor lineage is broken.
pub const EXIT_ANCESTOR_BROKEN: i32 = 62;
/// Exit code on `HARD STOP D6-4` (`author_history` collision).
pub const EXIT_AUTHOR_HISTORY_COLLISION: i32 = 64;
/// General release-gate failure exit code.
pub const EXIT_GATE_FAILED: i32 = 1;

/// Canonical error type for all release-gate checks.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ReleaseGateError {
    /// Negative canary gate failed (`EXIT 11`).
    #[error("canary gate failed: {0}")]
    CanaryFailed(String),
    /// Zero-skip gate detected ignored/skipped tests (`EXIT 12`).
    #[error("zero-skip violated: {0}")]
    ZeroSkipViolated(String),
    /// Ancestor chain check detected a rebased or orphaned phase commit (`EXIT 62`).
    #[error("ancestor lineage broken: {0}")]
    AncestorBroken(String),
    /// Reviewer model collided with `author_history` (`EXIT 64`, `D6-4`).
    #[error("author history collision (D6-4): {0}")]
    AuthorHistoryCollision(String),
    /// Byte-for-byte SHA-256 mismatch between `build-a` and `build-b` (`EXIT 1`).
    #[error("repro mismatch for `{artifact}`: a={sha_a} b={sha_b}")]
    ReproMismatch {
        /// Logical artifact identifier.
        artifact: String,
        /// SHA-256 hex digest from build A.
        sha_a: String,
        /// SHA-256 hex digest from build B.
        sha_b: String,
    },
    /// Forbidden license, banned crate, unpinned git source, or `cargo-auditable` drift.
    #[error("SBOM/license violation: {0}")]
    SbomLicenseViolation(String),
    /// 5-OS ABI, signing, or release-profile gate failed.
    #[error("binary ABI gate failed: {0}")]
    BinaryAbiGateFailed(String),
    /// 3-contour E2E matrix, UiSchemaV2 parity, 3-OS sandbox, or Thin UI guard failed.
    #[error("E2E qualification failed: {0}")]
    E2eMatrixFailed(String),
    /// Performance threshold or evidence manifest completeness check failed.
    #[error("evidence/perf gate failed: {0}")]
    EvidenceInvalid(String),
    /// PureEdDSA Ed25519 signature, digest, or SLSA payload verification failed.
    #[error("aifina.release.ed25519_invalid: {0}")]
    Ed25519Invalid(String),
    /// RFC 8785 JCS canonicalization or strict JSON scan failure.
    #[error("JCS/JSON failure: {0}")]
    JcsFailed(String),
    /// Port command execution or read-only artifact I/O failure.
    #[error("port execution failed: {0}")]
    PortFailed(String),
}

impl ReleaseGateError {
    const fn meta(&self) -> (i32, &'static str, u16) {
        match self {
            Self::CanaryFailed(_) => (EXIT_CANARY_SILENT_FAILURE, "canary_failed", 422),
            Self::ZeroSkipViolated(_) => (EXIT_ZERO_SKIP_VIOLATION, "zero_skip_violated", 422),
            Self::AncestorBroken(_) => (EXIT_ANCESTOR_BROKEN, "ancestor_broken", 409),
            Self::AuthorHistoryCollision(_) => (
                EXIT_AUTHOR_HISTORY_COLLISION,
                "author_history_collision",
                403,
            ),
            Self::ReproMismatch { .. } => (EXIT_GATE_FAILED, "repro_mismatch", 409),
            Self::SbomLicenseViolation(_) => (EXIT_GATE_FAILED, "sbom_license_violation", 422),
            Self::BinaryAbiGateFailed(_) => (EXIT_GATE_FAILED, "binary_abi_gate_failed", 422),
            Self::E2eMatrixFailed(_) => (EXIT_GATE_FAILED, "e2e_matrix_failed", 422),
            Self::EvidenceInvalid(_) => (EXIT_GATE_FAILED, "evidence_invalid", 422),
            Self::Ed25519Invalid(_) => (EXIT_GATE_FAILED, "ed25519_invalid", 422),
            Self::JcsFailed(_) => (EXIT_GATE_FAILED, "jcs_failed", 422),
            Self::PortFailed(_) => (EXIT_GATE_FAILED, "port_failed", 500),
        }
    }
    /// Canonical process exit code for this failure.
    #[must_use]
    pub const fn exit_code(&self) -> i32 {
        self.meta().0
    }
    /// Canonical RFC 9457 `urn:aifina:problem:release:*` URI.
    #[must_use]
    pub fn problem_type(&self) -> String {
        format!("urn:aifina:problem:release:{}", self.meta().1)
    }
    /// Machine code `aifina.release.<reason>`.
    #[must_use]
    pub fn machine_code(&self) -> String {
        format!("aifina.release.{}", self.meta().1)
    }
    /// Maps this error into an RFC 9457 [`ProblemDetails`] payload.
    #[must_use]
    pub fn to_problem_details(&self) -> ProblemDetails {
        let code = self.machine_code();
        let mut d = ProblemDetails::from_code(&code, self.to_string());
        d.problem_type = self.problem_type();
        d.code = code;
        d.status = self.meta().2;
        d
    }
}

#[cfg(test)]
extern crate self as aifina_release_gate;

#[cfg(test)]
#[path = "main.rs"]
mod cli_entry;

#[cfg(test)]
mod tests {
    #[test]
    fn cli_subcommands_exit_codes_and_zero_mutation_contract() -> Result<(), crate::ReleaseGateError>
    {
        super::cli_entry::verify_cli_subcommands_and_zero_mutation()
    }
}
