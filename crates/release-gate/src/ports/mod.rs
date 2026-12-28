//! Pure outbound hexagonal ports for release qualification (`0` SQL, `0` HTTP, `0` async runtime).
//!
//! [`SupervisorReceiptsPort`] is intentionally read-only: it exposes zero write methods so that
//! release verification can never mutate supervisor state directories.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ReleaseGateError;

/// Declarative process invocation passed across [`CommandRunnerPort`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSpec {
    /// Executable program name or path.
    pub program: String,
    /// Ordered argument vector.
    pub args: Vec<String>,
    /// Deterministic environment overrides.
    pub env: BTreeMap<String, String>,
    /// Optional working directory.
    pub cwd: Option<PathBuf>,
}

/// Captured process output returned by [`CommandRunnerPort`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutput {
    /// Process exit status (`0` indicates success).
    pub exit_code: i32,
    /// Captured UTF-8 standard output.
    pub stdout: String,
    /// Captured UTF-8 standard error.
    pub stderr: String,
}

/// Outbound port for hashing and checking existence of built release artifacts.
pub trait ArtifactHasherPort {
    /// Computes the lowercase 64-char SHA-256 hex digest of the file at `path`.
    fn sha256_hex(&self, path: &Path) -> Result<String, ReleaseGateError>;

    /// Returns `true` when `path` exists in the target filesystem or snapshot.
    fn exists(&self, path: &Path) -> bool;
}

/// Outbound port for executing external build or inspection commands.
pub trait CommandRunnerPort {
    /// Runs `spec` and returns its exit code and captured streams.
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, ReleaseGateError>;
}

/// Outbound port for read-only Git commit lineage queries (`merge-base --is-ancestor`).
pub trait GitLineagePort {
    /// Returns `true` iff `ancestor_sha` is an ancestor of `descendant_sha`.
    fn is_ancestor(
        &self,
        ancestor_sha: &str,
        descendant_sha: &str,
    ) -> Result<bool, ReleaseGateError>;

    /// Resolves the current `HEAD` commit SHA (40 lowercase hex chars).
    fn head_sha(&self) -> Result<String, ReleaseGateError>;
}

/// Strictly read-only outbound port for inspecting supervisor qualification receipts.
///
/// No write, create, append, or delete operations exist on this trait by design.
pub trait SupervisorReceiptsPort {
    /// Reads the raw bytes of `candidate-manifest.json` from the read-only receipts snapshot.
    fn read_candidate_manifest_raw(&self) -> Result<Vec<u8>, ReleaseGateError>;

    /// Reads the raw UTF-8 lines of `reviews/review-attempts.jsonl` from the read-only snapshot.
    fn read_review_attempts_jsonl(&self) -> Result<String, ReleaseGateError>;

    /// Returns a display label for the configured read-only receipts directory.
    fn receipts_root_display(&self) -> String;
}
