//! Workspace boundary gate (`R1..R8`): crate layering, platform independence, infrastructure
//! in domain crates, manifest inheritance, lint tables, dev-only testkit and `#[path]` escapes.
//!
//! Every violation has a stable one-line key such as `R2 aifina-studio -> aifina-treasury`.
//! Known violations live in `tools/ci/workspace-boundaries.allow`. The list is shrink-only:
//! the gate fails on a violation that is not listed and on a listed entry that no longer
//! occurs, so a removed edge must also be removed from the list.

mod graph;
mod manifests;
mod path_attrs;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{CiError, read_utf8_file};

/// Repository-relative path of the shrink-only exception list.
pub const ALLOW_LIST: &str = "tools/ci/workspace-boundaries.allow";

/// Crate exempt from the manifest rules: it is the patched `libsqlite3-sys` and keeps the
/// upstream package metadata.
pub(crate) const PATCHED_SYS_CRATE: &str = "libsqlite3-sys";

/// Dependency kind as reported by `cargo metadata`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DepKind {
    Normal,
    Dev,
    Build,
}

/// One dependency edge of a workspace member.
#[derive(Clone, Debug)]
pub(crate) struct Dep {
    pub(crate) name: String,
    pub(crate) kind: DepKind,
}

/// One workspace member with its parsed manifest.
#[derive(Clone, Debug)]
pub(crate) struct Member {
    pub(crate) name: String,
    pub(crate) dir: PathBuf,
    pub(crate) manifest: toml::Value,
    pub(crate) deps: Vec<Dep>,
}

/// Result of a boundary run against the exception list.
#[derive(Debug, Default)]
pub struct BoundaryReport {
    /// Every violation found, allowed or not.
    pub found: BTreeSet<String>,
    /// Violations missing from the exception list.
    pub new: Vec<String>,
    /// Exception entries that no longer match a violation.
    pub stale: Vec<String>,
}

impl BoundaryReport {
    /// True when there is nothing new and nothing stale.
    pub fn is_clean(&self) -> bool {
        self.new.is_empty() && self.stale.is_empty()
    }
}

/// Runs `R1..R8` over the workspace at `repo_root` and compares the result with the
/// exception list.
pub fn run_workspace_boundaries(repo_root: &Path) -> Result<BoundaryReport, CiError> {
    let workspace_root = repo_root.join("crates/aifina-rs");
    let root_manifest_path = workspace_root.join("Cargo.toml");
    let root_manifest = parse_toml(&root_manifest_path)?;
    let members = load_members(&root_manifest_path)?;

    let mut found = BTreeSet::new();
    graph::check(&members, &mut found);
    manifests::check(&root_manifest, &members, &mut found);
    path_attrs::check(repo_root, &members, &mut found)?;

    let allowed = read_allow_list(&repo_root.join(ALLOW_LIST))?;
    Ok(compare(found, &allowed))
}

/// Splits `found` into violations missing from `allowed` and entries of `allowed` that
/// no longer occur.
pub fn compare(found: BTreeSet<String>, allowed: &BTreeSet<String>) -> BoundaryReport {
    let new = found.difference(allowed).cloned().collect();
    let stale = allowed.difference(&found).cloned().collect();
    BoundaryReport { found, new, stale }
}

/// Parses the exception list: one key per line; lines starting with `#` are comments.
/// Keys may contain `#` themselves (`R8 ... #[path = "..."]`), so there are no trailing
/// comments.
pub fn parse_allow_list(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|key| !key.is_empty() && !key.starts_with('#'))
        .map(|key| key.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect()
}

fn read_allow_list(path: &Path) -> Result<BTreeSet<String>, CiError> {
    if !path.is_file() {
        return Ok(BTreeSet::new());
    }
    Ok(parse_allow_list(&read_utf8_file(path)?))
}

pub(crate) fn parse_toml(path: &Path) -> Result<toml::Value, CiError> {
    toml::from_str(&read_utf8_file(path)?).map_err(|e| CiError::TomlParse {
        path: path.display().to_string(),
        detail: e.to_string(),
    })
}

fn load_members(root_manifest: &Path) -> Result<Vec<Member>, CiError> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let output = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--no-deps", "--locked"])
        .arg("--manifest-path")
        .arg(root_manifest)
        .output()
        .map_err(|e| CiError::Io {
            path: "cargo metadata".to_owned(),
            source: e,
        })?;
    if !output.status.success() {
        return Err(CiError::Gate(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|e| CiError::Json {
            path: "cargo metadata".to_owned(),
            detail: e.to_string(),
        })?;
    let packages = metadata
        .get("packages")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| CiError::Gate("cargo metadata has no packages".to_owned()))?;
    let mut members = Vec::new();
    for package in packages {
        let field = |key: &str| package.get(key).and_then(serde_json::Value::as_str);
        let (Some(name), Some(manifest_path)) = (field("name"), field("manifest_path")) else {
            return Err(CiError::Gate(
                "cargo metadata package without name".to_owned(),
            ));
        };
        let manifest_path = PathBuf::from(manifest_path);
        let deps = package
            .get("dependencies")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|dep| {
                let name = dep.get("name")?.as_str()?.to_owned();
                let kind = match dep.get("kind").and_then(serde_json::Value::as_str) {
                    Some("dev") => DepKind::Dev,
                    Some("build") => DepKind::Build,
                    _ => DepKind::Normal,
                };
                Some(Dep { name, kind })
            })
            .collect();
        members.push(Member {
            name: name.to_owned(),
            dir: manifest_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default(),
            manifest: parse_toml(&manifest_path)?,
            deps,
        });
    }
    members.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(members)
}

#[cfg(test)]
mod tests {
    use super::{compare, parse_allow_list};

    #[test]
    fn allow_list_is_shrink_only() {
        let allowed = parse_allow_list(
            "# header\nR2 aifina-studio ->  aifina-treasury\n\nR7 a -> aifina-testkit\n",
        );
        let found = [
            "R2 aifina-studio -> aifina-treasury",
            "R3 aifina-docs -> sqlx",
        ]
        .map(str::to_owned)
        .into_iter()
        .collect();
        let report = compare(found, &allowed);
        assert_eq!(report.new, vec!["R3 aifina-docs -> sqlx".to_owned()]);
        assert_eq!(report.stale, vec!["R7 a -> aifina-testkit".to_owned()]);
        assert!(!report.is_clean());
    }

    #[test]
    fn allow_list_keys_may_contain_hash() {
        let key = r#"R8 src/lib.rs #[path = "../other/x.rs"]"#;
        assert!(parse_allow_list(&format!("# comment\n{key}\n")).contains(key));
    }
}
