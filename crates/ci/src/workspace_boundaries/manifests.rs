//! Manifest rules: `R4` workspace dependency inheritance, `R5` inherited package metadata,
//! `R6` lint tables.

use std::collections::{BTreeMap, BTreeSet};

use super::{Member, PATCHED_SYS_CRATE};

const DEP_TABLES: &[&str] = &["dependencies", "dev-dependencies", "build-dependencies"];

/// `R5`: package keys every member inherits from `[workspace.package]`.
const INHERITED_PACKAGE_KEYS: &[&str] = &[
    "version",
    "edition",
    "rust-version",
    "license",
    "authors",
    "repository",
    "publish",
];

pub(super) fn check(root: &toml::Value, members: &[Member], found: &mut BTreeSet<String>) {
    let workspace = root.get("workspace");
    let workspace_deps = workspace
        .and_then(|w| w.get("dependencies"))
        .and_then(toml::Value::as_table);
    let workspace_lints = workspace.and_then(|w| w.get("lints"));
    let mut external_users: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();

    for member in members.iter().filter(|m| m.name != PATCHED_SYS_CRATE) {
        let name = member.name.as_str();
        for (dep, spec) in dependency_entries(&member.manifest) {
            let inherits = is_workspace_true(spec);
            if spec.get("path").is_some() {
                found.insert(format!("R4 {name} {dep} uses a path dependency"));
            } else if workspace_deps.is_some_and(|deps| deps.contains_key(dep)) {
                if !inherits {
                    found.insert(format!(
                        "R4 {name} {dep} does not inherit the workspace version"
                    ));
                }
            } else if !inherits {
                external_users
                    .entry(dep.to_owned())
                    .or_default()
                    .insert(name);
            }
        }
        check_package_keys(member, found);
        check_lints(member, workspace_lints, found);
    }
    for (dep, users) in external_users {
        if users.len() > 1 {
            found.insert(format!(
                "R4 {dep} is shared but missing from [workspace.dependencies]"
            ));
        }
    }
}

/// Dependency entries from the plain and `[target.*]` dependency tables.
fn dependency_entries(manifest: &toml::Value) -> Vec<(&str, &toml::Value)> {
    let mut tables = vec![manifest];
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        tables.extend(targets.values());
    }
    tables
        .into_iter()
        .flat_map(|scope| DEP_TABLES.iter().filter_map(move |t| scope.get(*t)))
        .filter_map(toml::Value::as_table)
        .flat_map(|table| table.iter().map(|(k, v)| (k.as_str(), v)))
        .collect()
}

fn is_workspace_true(value: &toml::Value) -> bool {
    value.get("workspace").and_then(toml::Value::as_bool) == Some(true)
}

fn check_package_keys(member: &Member, found: &mut BTreeSet<String>) {
    let package = member.manifest.get("package");
    for key in INHERITED_PACKAGE_KEYS {
        if !package
            .and_then(|p| p.get(*key))
            .is_some_and(is_workspace_true)
        {
            found.insert(format!("R5 {} {key} is not inherited", member.name));
        }
    }
}

/// A member either inherits `[workspace.lints]` or repeats it exactly, with
/// `unsafe_code = "deny"` as the only allowed change (FFI crates opt in per item).
fn check_lints(member: &Member, workspace: Option<&toml::Value>, found: &mut BTreeSet<String>) {
    let Some(local) = member.manifest.get("lints") else {
        found.insert(format!("R6 {} has no [lints] table", member.name));
        return;
    };
    if is_workspace_true(local) {
        return;
    }
    let mut local = local.clone();
    if let Some(rust) = local.get_mut("rust").and_then(toml::Value::as_table_mut)
        && rust.get("unsafe_code").and_then(toml::Value::as_str) == Some("deny")
    {
        let original = workspace
            .and_then(|w| w.get("rust"))
            .and_then(|r| r.get("unsafe_code"))
            .cloned();
        match original {
            Some(value) => rust.insert("unsafe_code".to_owned(), value),
            None => rust.remove("unsafe_code"),
        };
    }
    if Some(&local) != workspace {
        found.insert(format!(
            "R6 {} [lints] differs from [workspace.lints]",
            member.name
        ));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::check;
    use crate::workspace_boundaries::Member;

    fn member(name: &str, manifest: &str) -> Member {
        Member {
            name: name.to_owned(),
            dir: Default::default(),
            manifest: toml::from_str(manifest).unwrap_or(toml::Value::Integer(0)),
            deps: Vec::new(),
        }
    }

    const ROOT: &str = r#"
        [workspace.dependencies]
        serde = "1"
        [workspace.lints.rust]
        unsafe_code = "forbid"
        missing_docs = "warn"
    "#;

    const PACKAGE: &str = r#"
        [package]
        version.workspace = true
        edition.workspace = true
        rust-version.workspace = true
        license.workspace = true
        authors.workspace = true
        repository.workspace = true
        publish.workspace = true
    "#;

    #[test]
    fn manifest_rules_report_stable_keys() {
        let root = toml::from_str(ROOT).unwrap_or(toml::Value::Integer(0));
        let ffi = member(
            "ffi",
            &format!(
                "{PACKAGE}\n[dependencies]\nserde = \"1\"\nlibc = \"0.2\"\n\
                 [lints.rust]\nunsafe_code = \"deny\"\nmissing_docs = \"warn\"\n"
            ),
        );
        let other = member(
            "other",
            "[package]\nversion = \"0.1.0\"\n[dependencies]\nlibc = \"0.2\"\n\
             local = { path = \"../local\" }\n[lints.rust]\nmissing_docs = \"allow\"\n",
        );
        let mut found = BTreeSet::new();
        check(&root, &[ffi, other], &mut found);
        assert!(found.contains("R4 ffi serde does not inherit the workspace version"));
        assert!(found.contains("R4 libc is shared but missing from [workspace.dependencies]"));
        assert!(found.contains("R4 other local uses a path dependency"));
        assert!(found.contains("R5 other version is not inherited"));
        assert!(found.contains("R6 other [lints] differs from [workspace.lints]"));
        assert!(
            !found
                .iter()
                .any(|key| key.starts_with("R5 ffi") || key.starts_with("R6 ffi"))
        );
    }
}
