//! Progressive Rust AST Slicer (`L0–L3`) for AiFina 2.0 (`crates/aifina-ctx`).
//!
//! Parses all Rust workspace crates via `syn::parse_file` + `syn::visit::Visit` (fail-closed)
//! along with `apps/aifina-client` and `apps/aifina-web` metadata and DDL tables, emitting a
//! byte-deterministic RFC 8785 JCS index at `architecture/generated/ast-facts.json` with
//! `sourceTreeSha256` (zero absolute paths, zero timestamps).

#![forbid(unsafe_code)]

pub mod indexer;

use std::path::{Path, PathBuf};

use thiserror::Error;

/// Maximum byte budget for `aifina-ctx locate <query>` (`L1`).
pub const MAX_LOCATE_BYTES: usize = 2560;

/// Maximum byte budget for `aifina-ctx slice <module>` (`L2`).
pub const MAX_SLICE_BYTES: usize = 12288;

/// Structured fail-closed error type for `aifina-ctx`.
#[derive(Debug, Error)]
pub enum CtxError {
    /// Filesystem I/O failure.
    #[error("I/O error at `{path}`: {source}")]
    Io {
        /// File or directory path.
        path: String,
        /// Underlying OS I/O error.
        #[source]
        source: std::io::Error,
    },

    /// Invalid UTF-8 file contents.
    #[error("non-UTF-8 file `{path}`: {detail}")]
    Utf8 {
        /// File path.
        path: String,
        /// UTF-8 decode error.
        detail: String,
    },

    /// Rust AST parse error (`syn::Error`).
    #[error("Rust AST parse error in `{path}`: {detail}")]
    AstParse {
        /// File path.
        path: String,
        /// `syn::Error` detail.
        detail: String,
    },

    /// TOML manifest parse error.
    #[error("TOML parse error in `{path}`: {detail}")]
    TomlParse {
        /// File path.
        path: String,
        /// TOML error detail.
        detail: String,
    },

    /// JSON / JCS serialization or parse error.
    #[error("JSON/JCS error: {0}")]
    Json(String),

    /// Freshness verification mismatch (`sourceTreeSha256` stale or missing `ast-facts.json`).
    #[error("ast-facts.json freshness check failed: {0}")]
    Stale(String),

    /// Unknown target crate/module or invalid CLI args.
    #[error("invalid arguments or target: {0}")]
    InvalidArgs(String),
}

/// Discovers the repository root containing `crates/aifina-rs/Cargo.toml`.
pub fn discover_repo_root() -> Result<PathBuf, CtxError> {
    if let Ok(env_dir) = std::env::var("AIFINA_REPO_DIR")
        && !env_dir.trim().is_empty()
    {
        let p = PathBuf::from(env_dir);
        if p.join("crates/aifina-rs/Cargo.toml").is_file() {
            return Ok(p);
        }
    }
    let cwd = std::env::current_dir().map_err(|e| CtxError::Io {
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
        return fallback.canonicalize().map_err(|e| CtxError::Io {
            path: fallback.display().to_string(),
            source: e,
        });
    }
    Err(CtxError::InvalidArgs(
        "unable to locate AiFina repository root containing crates/aifina-rs/Cargo.toml".to_owned(),
    ))
}

/// Normalizes a path relative to `base` using forward slashes.
pub fn relative_slash_path(base: &Path, path: &Path) -> Result<String, CtxError> {
    let rel = path.strip_prefix(base).map_err(|_| {
        CtxError::InvalidArgs(format!(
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
