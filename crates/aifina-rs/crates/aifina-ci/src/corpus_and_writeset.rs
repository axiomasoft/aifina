//! Corpus lock (`D6-2`), write-set guard, `deny.toml` policy check, and Kahn DAG check (`L09`).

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

/// Checks `crates/aifina-rs/Cargo.toml`, member `Cargo.toml`s, `Cargo.lock`, and `deny.toml` (`L09`).
/// Performs Kahn's topological sort on the workspace crate DAG (fail-closed on any cycle).
pub fn check_workspace_dag_and_deny(workspace_root: &Path) -> Result<Vec<LintHit>, CiError> {
    let mut hits = Vec::new();
    let root_manifest = workspace_root.join("Cargo.toml");
    let root_text = read_utf8_file(&root_manifest)?;
    let root_toml: toml::Value = toml::from_str(&root_text).map_err(|e| CiError::TomlParse {
        path: root_manifest.display().to_string(),
        detail: e.to_string(),
    })?;

    // 1. Validate `deny.toml` existence and policy rules
    let deny_path = workspace_root.join("deny.toml");
    if !deny_path.is_file() {
        hits.push(LintHit {
            line: 1,
            relative_file: "crates/aifina-rs/deny.toml".to_owned(),
            rule_code: "L09".to_owned(),
            message: "missing crates/aifina-rs/deny.toml".to_owned(),
        });
    } else {
        let deny_text = read_utf8_file(&deny_path)?;
        let deny_toml: toml::Value =
            toml::from_str(&deny_text).map_err(|e| CiError::TomlParse {
                path: deny_path.display().to_string(),
                detail: e.to_string(),
            })?;
        check_deny_toml_contents(&deny_toml, &mut hits);
    }

    // 2. Check workspace members + build Kahn DAG
    let members = root_toml
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(toml::Value::as_array)
        .ok_or_else(|| CiError::TomlParse {
            path: root_manifest.display().to_string(),
            detail: "missing [workspace].members array".to_owned(),
        })?;

    let mut member_manifests: BTreeMap<String, (PathBuf, toml::Value)> = BTreeMap::new();
    for m in members {
        let member_rel = m.as_str().ok_or_else(|| CiError::TomlParse {
            path: root_manifest.display().to_string(),
            detail: "non-string workspace member entry".to_owned(),
        })?;
        let member_toml_path = workspace_root.join(member_rel).join("Cargo.toml");
        let text = read_utf8_file(&member_toml_path)?;
        let parsed: toml::Value = toml::from_str(&text).map_err(|e| CiError::TomlParse {
            path: member_toml_path.display().to_string(),
            detail: e.to_string(),
        })?;
        let pkg_name = parsed
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(toml::Value::as_str)
            .ok_or_else(|| CiError::TomlParse {
                path: member_toml_path.display().to_string(),
                detail: "missing [package].name".to_owned(),
            })?
            .to_owned();
        member_manifests.insert(pkg_name, (member_toml_path, parsed));
    }

    let workspace_pkgs: BTreeSet<String> = member_manifests.keys().cloned().collect();
    let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
    for pkg in &workspace_pkgs {
        adj.insert(pkg.clone(), Vec::new());
        in_degree.insert(pkg.clone(), 0);
    }

    for (pkg, (toml_path, parsed)) in &member_manifests {
        let rel_toml = format!(
            "crates/aifina-rs/{}",
            toml_path
                .strip_prefix(workspace_root)
                .unwrap_or(toml_path)
                .to_string_lossy()
                .replace('\\', "/")
        );

        // Enforce `[lints] workspace = true` on domain crates
        if DOMAIN_FORBID_UNSAFE_CRATES.contains(&pkg.as_str()) {
            let inherits_ws = parsed
                .get("lints")
                .and_then(|l| l.get("workspace"))
                .and_then(toml::Value::as_bool)
                .unwrap_or(false);
            if !inherits_ws {
                hits.push(LintHit {
                    line: 1,
                    relative_file: rel_toml.clone(),
                    rule_code: "L09".to_owned(),
                    message: format!("domain crate `{pkg}` must set `[lints] workspace = true` (`unsafe_code = \"forbid\"`)"),
                });
            }
        }

        // Enforce `aifina-ports` zero runtime/DB/HTTP deps
        let deps = collect_table_deps(parsed, "dependencies");
        let build_deps = collect_table_deps(parsed, "build-dependencies");
        let all_runtime_deps: BTreeSet<String> = deps.into_iter().chain(build_deps).collect();

        if pkg == "aifina-ports" {
            for forbidden in [
                "axum",
                "sqlx",
                "rusqlite",
                "tokio",
                "futures",
                "async-trait",
                "duckdb",
            ] {
                if all_runtime_deps.contains(forbidden) {
                    hits.push(LintHit {
                        line: 1,
                        relative_file: rel_toml.clone(),
                        rule_code: "L08".to_owned(),
                        message: format!(
                            "aifina-ports MUST NOT depend on runtime/DB crate `{forbidden}`"
                        ),
                    });
                }
            }
        }

        for dep in &all_runtime_deps {
            if BANNED_CRATES.contains(&dep.as_str()) {
                hits.push(LintHit {
                    line: 1,
                    relative_file: rel_toml.clone(),
                    rule_code: "L09".to_owned(),
                    message: format!("crate `{pkg}` depends on banned crate `{dep}`"),
                });
            }
            if workspace_pkgs.contains(dep) && dep != pkg {
                if let Some(children) = adj.get_mut(dep) {
                    children.push(pkg.clone());
                }
                if let Some(deg) = in_degree.get_mut(pkg) {
                    *deg += 1;
                }
            }
        }
    }

    // Kahn's topological sort
    if let Err(cycle_nodes) = run_kahn_toposort(&adj, &mut in_degree) {
        hits.push(LintHit {
            line: 1,
            relative_file: "crates/aifina-rs/Cargo.toml".to_owned(),
            rule_code: "L09".to_owned(),
            message: format!(
                "workspace dependency cycle detected by Kahn DAG check involving: {}",
                cycle_nodes.join(", ")
            ),
        });
    }

    // Check `Cargo.lock` for banned crates or duplicate `arrow`/`quick-xml`
    let lock_path = workspace_root.join("Cargo.lock");
    if lock_path.is_file() {
        let lock_text = read_utf8_file(&lock_path)?;
        let lock_toml: toml::Value =
            toml::from_str(&lock_text).map_err(|e| CiError::TomlParse {
                path: lock_path.display().to_string(),
                detail: e.to_string(),
            })?;
        check_cargo_lock(&lock_toml, &mut hits);
    }

    Ok(hits)
}

/// Runs Kahn's algorithm on `adj` (`dep -> [dependents]`) and `in_degree`.
/// Returns topological order on success, or the remaining cyclic node names on cycle.
pub fn run_kahn_toposort(
    adj: &BTreeMap<String, Vec<String>>,
    in_degree: &mut BTreeMap<String, usize>,
) -> Result<Vec<String>, Vec<String>> {
    let mut queue: VecDeque<String> = in_degree
        .iter()
        .filter_map(|(k, &deg)| if deg == 0 { Some(k.clone()) } else { None })
        .collect();
    let mut order = Vec::new();
    while let Some(node) = queue.pop_front() {
        order.push(node.clone());
        if let Some(neighbors) = adj.get(&node) {
            for next in neighbors {
                if let Some(deg) = in_degree.get_mut(next) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        queue.push_back(next.clone());
                    }
                }
            }
        }
    }
    if order.len() != in_degree.len() {
        let cycle: Vec<String> = in_degree
            .iter()
            .filter_map(|(k, &deg)| if deg > 0 { Some(k.clone()) } else { None })
            .collect();
        return Err(cycle);
    }
    Ok(order)
}

fn collect_table_deps(parsed: &toml::Value, table_name: &str) -> Vec<String> {
    parsed
        .get(table_name)
        .and_then(toml::Value::as_table)
        .map(|tbl| tbl.keys().cloned().collect())
        .unwrap_or_default()
}

fn check_deny_toml_contents(deny_toml: &toml::Value, hits: &mut Vec<LintHit>) {
    let banned_in_deny: BTreeSet<String> = deny_toml
        .get("bans")
        .and_then(|b| b.get("deny"))
        .and_then(toml::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.as_str().map(ToOwned::to_owned).or_else(|| {
                        item.get("name")
                            .and_then(toml::Value::as_str)
                            .map(ToOwned::to_owned)
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    for req in BANNED_CRATES {
        if !banned_in_deny.contains(req) {
            hits.push(LintHit {
                line: 1,
                relative_file: "crates/aifina-rs/deny.toml".to_owned(),
                rule_code: "L09".to_owned(),
                message: format!("deny.toml [bans].deny missing banned crate `{req}`"),
            });
        }
    }

    let allowed_licenses: BTreeSet<String> = deny_toml
        .get("licenses")
        .and_then(|l| l.get("allow"))
        .and_then(toml::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default();

    for forbidden_lic in ["GPL-2.0", "GPL-3.0", "AGPL-3.0", "LGPL-3.0"] {
        if allowed_licenses.contains(forbidden_lic) {
            hits.push(LintHit {
                line: 1,
                relative_file: "crates/aifina-rs/deny.toml".to_owned(),
                rule_code: "L09".to_owned(),
                message: format!("deny.toml must NOT allow copyleft license `{forbidden_lic}`"),
            });
        }
    }
}

fn check_cargo_lock(lock_toml: &toml::Value, hits: &mut Vec<LintHit>) {
    let Some(packages) = lock_toml.get("package").and_then(toml::Value::as_array) else {
        return;
    };
    let mut arrow_versions = BTreeSet::new();
    let mut aifina_quick_xml_versions = BTreeSet::new();

    for pkg in packages {
        let Some(name) = pkg.get("name").and_then(toml::Value::as_str) else {
            continue;
        };
        let version = pkg
            .get("version")
            .and_then(toml::Value::as_str)
            .unwrap_or_default();
        let deps: Vec<&str> = pkg
            .get("dependencies")
            .and_then(toml::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().and_then(|s| s.split_whitespace().next()))
                    .collect()
            })
            .unwrap_or_default();

        // Completely banned crates that must not appear anywhere in Cargo.lock
        if matches!(
            name,
            "serde_jcs"
                | "duckdb"
                | "gost3410"
                | "sea-orm"
                | "rquickjs"
                | "cel-interpreter"
                | "serde_yml"
        ) {
            hits.push(LintHit {
                line: 1,
                relative_file: "crates/aifina-rs/Cargo.lock".to_owned(),
                rule_code: "L09".to_owned(),
                message: format!("Cargo.lock contains banned crate `{name}` ({version})"),
            });
        }

        // Workspace crates must never directly depend on `chrono` or `serde_yaml`
        if name.starts_with("aifina-") || name == "libsqlite3-sys" {
            for dep in &deps {
                if BANNED_CRATES.contains(dep) {
                    hits.push(LintHit {
                        line: 1,
                        relative_file: "crates/aifina-rs/Cargo.lock".to_owned(),
                        rule_code: "L09".to_owned(),
                        message: format!(
                            "workspace crate `{name}` depends on banned crate `{dep}`"
                        ),
                    });
                }
            }
        }

        // `rmcp` must not pull `chrono` or `oauth2` (`RUSTSEC-2026-0543`)
        if name == "rmcp" && (deps.contains(&"chrono") || deps.contains(&"oauth2")) {
            hits.push(LintHit {
                line: 1,
                relative_file: "crates/aifina-rs/Cargo.lock".to_owned(),
                rule_code: "L09".to_owned(),
                message: "rmcp MUST NOT enable `chrono` or `auth`/`oauth2` (RUSTSEC-2026-0543)"
                    .to_owned(),
            });
        }

        if name == "arrow" {
            arrow_versions.insert(version.to_owned());
        }
        if name == "aifina-crypto-gost" || name == "aifina-xml-xsd" {
            for d in pkg
                .get("dependencies")
                .and_then(toml::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str())
            {
                if d.starts_with("quick-xml") {
                    aifina_quick_xml_versions.insert(d.to_owned());
                }
            }
        }
    }
    if arrow_versions.len() > 1 {
        hits.push(LintHit {
            line: 1,
            relative_file: "crates/aifina-rs/Cargo.lock".to_owned(),
            rule_code: "L09".to_owned(),
            message: format!(
                "duplicate `arrow` versions in Cargo.lock: {:?}",
                arrow_versions
            ),
        });
    }
    if aifina_quick_xml_versions.len() > 1 {
        hits.push(LintHit {
            line: 1,
            relative_file: "crates/aifina-rs/Cargo.lock".to_owned(),
            rule_code: "L09".to_owned(),
            message: format!(
                "duplicate `quick-xml` versions across workspace crates: {:?}",
                aifina_quick_xml_versions
            ),
        });
    }
}
