//! Anti-Decay CI Suite for AiFina 2.0 (`L01..L17` + Country-Token Ban + Reuse First +
//! Thin UI Guards + `Canary Gate` (`EXIT 11`) + `Zero-Skip` (`EXIT 12`) + `T13` Pooler Lint +
//! JSON Schema Draft 2020-12 + RFC 8785 JCS 440 Vectors + Corpus/WriteSet/DAG Checks).

#![forbid(unsafe_code)]

pub mod canary_gate;
pub mod corpus_and_writeset;
pub mod jcs_gate;
pub mod json_schema_gate;
pub mod pii_ledger_leak_gate;
pub mod pooler_tx_lint;
pub mod rls_mutation_suite;
pub mod rules;
pub mod zero_skip;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Exit code emitted when the negative canary gate detects a silent rule or hit mismatch.
pub const EXIT_CANARY_SILENT_FAILURE: i32 = 11;

/// Exit code emitted when `zero-skip` detects skipped/ignored tests or zero executed tests.
pub const EXIT_ZERO_SKIP_VIOLATION: i32 = 12;

/// Exit code emitted when an RLS mutant survives or baseline `C01..C08` fails (`P2.2 §3.4`).
pub const EXIT_RLS_MUTATION_SURVIVOR: i32 = 13;

/// Exit code emitted on invalid CLI arguments or missing/invalid card DAG metadata.
pub const EXIT_INVALID_CLI_OR_DAG: i32 = 2;

/// Canonical 17 anti-decay rule codes (`L01..L17`).
pub const ALL_CANONICAL_RULES: [&str; 17] = [
    "L01", "L02", "L03", "L04", "L05", "L06", "L07", "L08", "L09", "L10", "L11", "L12", "L13",
    "L14", "L15", "L16", "L17",
];

/// Single static-analysis violation emitted by `aifina-ci`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LintHit {
    /// 1-based source line number where the violation occurs.
    pub line: u32,
    /// Relative path from the scanned root (forward-slash normalized).
    pub relative_file: String,
    /// Rule code (`L01`..`L17` or `T13`).
    pub rule_code: String,
    /// Human-readable diagnostic message (excluded from canary bijection tuple).
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub message: String,
}

/// Canonical tuple recorded in `tools/ci_canary_fixtures/expected_canary_hits.json`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CanaryExpectedHit {
    /// 1-based line number (`±0` tolerance).
    pub line: u32,
    /// File path relative to `tools/ci_canary_fixtures/`.
    pub relative_file: String,
    /// Canonical rule code (`L01`..`L17` or `T13`).
    pub rule_code: String,
}

/// Canonical RFC 8785 JCS manifest for `expected_canary_hits.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanaryManifest {
    /// Sorted list of expected `(rule_code, relative_file, line)` hits.
    pub hits: Vec<CanaryExpectedHit>,
    /// Schema version (`1`).
    pub schema_version: u32,
}

/// Structured error returned by all fail-closed `aifina-ci` gates.
#[derive(Debug, Error)]
pub enum CiError {
    /// Filesystem I/O failure (fail-closed).
    #[error("I/O error at `{path}`: {source}")]
    Io {
        /// File or directory path involved.
        path: String,
        /// Underlying OS I/O error.
        #[source]
        source: std::io::Error,
    },

    /// Invalid UTF-8 file contents (fail-closed).
    #[error("non-UTF-8 file `{path}`: {detail}")]
    Utf8 {
        /// Path of the non-UTF-8 file.
        path: String,
        /// Error description.
        detail: String,
    },

    /// Rust AST parse error via `syn::parse_file` (fail-closed, zero regex fallback).
    #[error("Rust AST parse error in `{path}`: {detail}")]
    AstParse {
        /// Path of the Rust source file.
        path: String,
        /// `syn::Error` message.
        detail: String,
    },

    /// TOML manifest parse error (`Cargo.toml` / `deny.toml`).
    #[error("TOML parse error in `{path}`: {detail}")]
    TomlParse {
        /// Path of the TOML file.
        path: String,
        /// Parser detail.
        detail: String,
    },

    /// JSON parse or canonicalization failure.
    #[error("JSON error in `{path}`: {detail}")]
    Json {
        /// Path or context.
        path: String,
        /// Parser/canonicalizer detail.
        detail: String,
    },

    /// JSON Schema Draft 2020-12 compilation or validation failure.
    #[error("JSON Schema gate failed: {0}")]
    SchemaValidation(String),

    /// RFC 8785 JCS conformance gate failure.
    #[error("JCS gate failed: {0}")]
    Jcs(String),

    /// Canary gate failed (`EXIT 11`).
    #[error("CANARY_SILENT_FAILURE: {0}")]
    Canary(String),

    /// Zero-skip gate failed (`EXIT 12`).
    #[error("ZERO_SKIP_VIOLATION: {0}")]
    ZeroSkip(String),

    /// RLS mutation suite failed or mutant survived (`EXIT 13`).
    #[error("RLS_MUTATION_SURVIVOR: {0}")]
    RlsMutationSurvivor(String),

    /// Invalid CLI arguments or card DAG failure (`EXIT 2`).
    #[error("invalid CLI or DAG configuration: {0}")]
    InvalidArgs(String),

    /// General CI gate violation (`EXIT 1`).
    #[error("CI gate failed: {0}")]
    Gate(String),
}

impl CiError {
    /// Returns the canonical process exit code for this error.
    #[must_use]
    pub const fn exit_code(&self) -> i32 {
        match self {
            Self::Canary(_) => EXIT_CANARY_SILENT_FAILURE,
            Self::ZeroSkip(_) => EXIT_ZERO_SKIP_VIOLATION,
            Self::RlsMutationSurvivor(_) => EXIT_RLS_MUTATION_SURVIVOR,
            Self::InvalidArgs(_) => EXIT_INVALID_CLI_OR_DAG,
            _ => 1,
        }
    }
}

/// Normalizes a path relative to `base` using `/` separators.
pub fn relative_slash_path(base: &Path, path: &Path) -> Result<String, CiError> {
    let rel = path.strip_prefix(base).map_err(|_| {
        CiError::Gate(format!(
            "path `{}` is outside base `{}`",
            path.display(),
            base.display()
        ))
    })?;
    Ok(rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/"))
}

/// Discovers the monorepo root from `CARGO_MANIFEST_DIR`, `AIFINA_REPO_DIR`, or current dir.
pub fn discover_repo_root() -> Result<PathBuf, CiError> {
    if let Ok(env_dir) = std::env::var("AIFINA_REPO_DIR")
        && !env_dir.trim().is_empty()
    {
        let p = PathBuf::from(env_dir);
        if p.join("crates/aifina-rs/Cargo.toml").is_file() {
            return Ok(p);
        }
    }
    let cwd = std::env::current_dir().map_err(|e| CiError::Io {
        path: ".".to_owned(),
        source: e,
    })?;
    let mut cur = cwd.as_path();
    loop {
        if cur.join("crates/aifina-rs/Cargo.toml").is_file() {
            return Ok(cur.to_path_buf());
        }
        match cur.parent() {
            Some(parent) => cur = parent,
            None => break,
        }
    }
    let fallback = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    if fallback.join("crates/aifina-rs/Cargo.toml").is_file() {
        return fallback.canonicalize().map_err(|e| CiError::Io {
            path: fallback.display().to_string(),
            source: e,
        });
    }
    Err(CiError::Gate(
        "unable to locate AiFina repository root containing crates/aifina-rs/Cargo.toml".to_owned(),
    ))
}

/// Reads a UTF-8 file fail-closed.
pub fn read_utf8_file(path: &Path) -> Result<String, CiError> {
    let bytes = std::fs::read(path).map_err(|e| CiError::Io {
        path: path.display().to_string(),
        source: e,
    })?;
    String::from_utf8(bytes).map_err(|e| CiError::Utf8 {
        path: path.display().to_string(),
        detail: e.to_string(),
    })
}

/// Sorts lint hits canonically by `(rule_code, relative_file, line, message)`.
pub fn sort_hits(hits: &mut [LintHit]) {
    hits.sort_by(|a, b| {
        a.rule_code
            .cmp(&b.rule_code)
            .then_with(|| a.relative_file.cmp(&b.relative_file))
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.message.cmp(&b.message))
    });
}
