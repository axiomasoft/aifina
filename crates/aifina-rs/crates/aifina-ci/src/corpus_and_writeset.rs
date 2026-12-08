//! Corpus lock (`D6-2`), write-set guard, `deny.toml` policy check, and Kahn DAG check (`L09`).

mod dependency_graph;
pub use dependency_graph::check_workspace_dag_and_deny;
pub use dependency_graph::run_kahn_toposort;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{CiError, LintHit, read_utf8_file};

/// Canonical banned crates per `specs/v2/01 §4.1` and `crates/aifina-rs/Cargo.toml`.
pub const BANNED_CRATES: [&str; 9] = [
    "serde_jcs",
    "chrono",
    "duckdb",
    "gost3410",
    "sea-orm",
    "rquickjs",
    "cel-interpreter",
    "serde_yaml",
    "serde_yml",
];

/// Layer 0 and Layer 2 domain crates that MUST maintain `unsafe_code = "forbid"`.
pub const DOMAIN_FORBID_UNSAFE_CRATES: [&str; 17] = [
    "aifina-core",
    "aifina-ports",
    "aifina-authz",
    "aifina-org",
    "aifina-parties",
    "aifina-ledger",
    "aifina-tax",
    "aifina-stock",
    "aifina-assets",
    "aifina-treasury",
    "aifina-docs",
    "aifina-analytics",
    "aifina-studio",
    "aifina-licensing",
    "aifina-partners",
    "aifina-bridges",
    "aifina-migration",
];

/// Verifies `tools/statutory_harness/vectors.lock.json` integrity and locked vector SHA-256 digests (`D6-2`).
pub fn verify_corpus_lock(repo_root: &Path, manifest_path: &Path) -> Result<(), CiError> {
    let resolved = if manifest_path.is_absolute() {
        manifest_path.to_path_buf()
    } else {
        repo_root.join(manifest_path)
    };
    let raw = read_utf8_file(&resolved)?;
    let parsed: Value = serde_json::from_str(&raw).map_err(|e| CiError::Json {
        path: resolved.display().to_string(),
        detail: e.to_string(),
    })?;
    let schema_ver = parsed
        .get("schema_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            CiError::Gate("vectors.lock.json missing integer `schema_version`".to_owned())
        })?;
    if schema_ver != 1 {
        return Err(CiError::Gate(format!(
            "unsupported vectors.lock.json schema_version `{schema_ver}`"
        )));
    }
    let vectors = parsed
        .get("vectors")
        .and_then(Value::as_object)
        .ok_or_else(|| CiError::Gate("vectors.lock.json missing `vectors` object".to_owned()))?;

    let harness_dir = resolved.parent().unwrap_or(repo_root);
    for (rel_file, expected_val) in vectors {
        let expected_sha = expected_val
            .as_str()
            .or_else(|| expected_val.get("sha256").and_then(Value::as_str))
            .ok_or_else(|| {
                CiError::Gate(format!(
                    "vectors.lock.json entry `{rel_file}` missing sha256 string"
                ))
            })?;
        let target = if rel_file.starts_with("tools/") {
            repo_root.join(rel_file)
        } else {
            harness_dir.join(rel_file)
        };
        let bytes = std::fs::read(&target).map_err(|e| CiError::Io {
            path: target.display().to_string(),
            source: e,
        })?;
        let actual_sha = hex::encode(Sha256::digest(&bytes));
        if actual_sha != expected_sha {
            return Err(CiError::Gate(format!(
                "D6-2 corpus lock mismatch for `{rel_file}`: expected {expected_sha}, got {actual_sha}"
            )));
        }
    }

    // If inside a git checkout, fail closed if `tools/statutory_harness` has local mutations.
    if repo_root.join(".git").exists() {
        let output = Command::new("git")
            .args(["status", "--porcelain", "--", "tools/statutory_harness"])
            .current_dir(repo_root)
            .output()
            .map_err(|e| CiError::Io {
                path: "git".to_owned(),
                source: e,
            })?;
        if !output.status.success() {
            return Err(CiError::Gate(
                "git status failed while verifying statutory_harness lock".to_owned(),
            ));
        }
        let dirty = String::from_utf8_lossy(&output.stdout);
        if !dirty.trim().is_empty() {
            return Err(CiError::Gate(format!(
                "D6-2 forbidden mutation detected in tools/statutory_harness:\n{dirty}"
            )));
        }
    }

    Ok(())
}

/// Enforces `§2 Locked Write Set` & `D6-2` forbidden path rules (`--allow-extra-path` / `WRITE_SET_EXPANSION`).
pub fn verify_write_set(
    repo_root: &Path,
    card_path: &Path,
    allow_extra_paths: &[String],
    explicit_changed: Option<&[String]>,
) -> Result<(), CiError> {
    let resolved_card = if card_path.is_absolute() {
        card_path.to_path_buf()
    } else {
        repo_root.join(card_path)
    };
    let card_md = read_utf8_file(&resolved_card)?;
    let card_name = resolved_card
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let is_p1_7_card = card_name.starts_with("P1.7-");

    let mut allowed_prefixes = extract_backtick_paths_in_section(&card_md, "### Create / Modify");
    for extra in allow_extra_paths {
        allowed_prefixes.push(extra.trim().trim_start_matches("./").to_owned());
    }
    if let Ok(env_exp) = std::env::var("WRITE_SET_EXPANSION") {
        for tok in env_exp.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            allowed_prefixes.push(tok.trim_start_matches("./").to_owned());
        }
    }

    let changed_files = match explicit_changed {
        Some(list) => list.to_vec(),
        None => collect_git_changed_files(repo_root)?,
    };

    for rel in changed_files {
        let norm = rel.trim().replace('\\', "/");
        if norm.is_empty() {
            continue;
        }
        // D6-2 hard Forbidden checks (never overridable by WRITE_SET_EXPANSION)
        if norm.starts_with('/') || norm.contains("..") {
            return Err(CiError::Gate(format!(
                "D6-2 forbidden path outside repository root: `{norm}`"
            )));
        }
        if norm.starts_with("tools/statutory_harness/vectors") || norm.contains("golden-vectors/") {
            return Err(CiError::Gate(format!(
                "D6-2 forbidden mutation of locked golden vectors: `{norm}`"
            )));
        }
        if !is_p1_7_card
            && (norm.starts_with("crates/aifina-rs/crates/aifina-ci/")
                || norm.starts_with("tools/ci_canary_fixtures/"))
        {
            return Err(CiError::Gate(format!(
                "D6-2 forbidden modification of anti-decay CI / canary fixtures outside P1.7: `{norm}`"
            )));
        }

        if !allowed_prefixes.is_empty() {
            let permitted = allowed_prefixes.iter().any(|p| {
                let clean = p.trim_end_matches('*').trim_end_matches('/');
                !clean.is_empty()
                    && (norm == clean
                        || norm.starts_with(&format!("{clean}/"))
                        || norm.starts_with(clean))
            });
            if !permitted {
                return Err(CiError::Gate(format!(
                    "changed path `{norm}` is outside card Locked Write Set (pass --allow-extra-path or WRITE_SET_EXPANSION for justified in-repo expansion)"
                )));
            }
        }
    }
    Ok(())
}

fn collect_git_changed_files(repo_root: &Path) -> Result<Vec<String>, CiError> {
    if !repo_root.join(".git").exists() {
        return Ok(Vec::new());
    }
    let out = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(repo_root)
        .output()
        .map_err(|e| CiError::Io {
            path: "git".to_owned(),
            source: e,
        })?;
    if !out.status.success() {
        return Err(CiError::Gate(
            "git status failed in verify-write-set".to_owned(),
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut files = Vec::new();
    for line in text.lines() {
        if line.len() >= 4 {
            let path_part = line[3..].trim();
            let final_path = match path_part.split_once(" -> ") {
                Some((_, rhs)) => rhs.trim(),
                None => path_part,
            };
            files.push(final_path.to_owned());
        }
    }
    Ok(files)
}

fn extract_backtick_paths_in_section(markdown: &str, heading: &str) -> Vec<String> {
    let mut in_section = false;
    let mut paths = Vec::new();
    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("### ") || trimmed.starts_with("## ") {
            if trimmed == heading {
                in_section = true;
                continue;
            }
            if in_section {
                break;
            }
        }
        if !in_section {
            continue;
        }
        let mut rest = line;
        while let Some(start) = rest.find('`') {
            let after = &rest[start + 1..];
            let Some(end) = after.find('`') else {
                break;
            };
            let token = after[..end].trim();
            if token.contains('/') && !token.contains(' ') && !token.starts_with("http") {
                paths.push(token.trim_start_matches("./").to_owned());
            }
            rest = &after[end + 1..];
        }
    }
    paths
}
