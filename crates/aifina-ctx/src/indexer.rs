//! Deterministic AST indexing (`syn`), atomic JCS persistence, freshness verification,
//! `locate` (`<= 2560 B`), and `slice` (`<= 12288 B`, `< 150 ms`).

mod query;
pub use query::locate_query;
pub use query::slice_module;
mod symbols;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use aifina_core::canonicalize_jcs_string;
use serde::{Deserialize, Serialize};
use syn::visit::{self, Visit};
use syn::{
    File, FnArg, ItemEnum, ItemFn, ItemMod, ItemStruct, ItemTrait, PatType, ReturnType, TraitItem,
    Type, Visibility,
};
mod sources;
use sources::Sources;

use crate::{CtxError, MAX_LOCATE_BYTES, MAX_SLICE_BYTES, relative_slash_path};

mod sql_tables;

/// Relative path of the generated canonical AST facts artifact.
pub const AST_FACTS_REL_PATH: &str = "architecture/generated/ast-facts.json";

/// Root canonical AST facts index written to `architecture/generated/ast-facts.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AstFactsIndex {
    /// Index schema version (`1`).
    pub schema_version: u32,
    /// Deterministic SHA-256 over all indexed files' relative paths and byte contents.
    pub source_tree_sha256: String,
    /// Sorted list of indexed Rust workspace crates.
    pub crates: Vec<CrateFacts>,
    /// Sorted list of indexed SQL tables from reference/generated migrations.
    pub tables: Vec<TableFact>,
    /// Metadata for thin UI renderers (`apps/aifina-client`, `apps/aifina-web`).
    pub ui_apps: Vec<UiAppFact>,
}

/// Public AST & DAG facts for one Rust workspace crate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrateFacts {
    /// Cargo package name (e.g., `aifina-ports`).
    pub name: String,
    /// Relative directory inside the repository (e.g., `crates/aifina-ports`).
    pub relative_path: String,
    /// Sorted direct internal workspace dependencies.
    pub dependencies: Vec<String>,
    /// Sorted internal workspace crates that depend on this crate.
    pub dependents: Vec<String>,
    /// Sorted public symbols (`mod`, `trait`, `struct`, `enum`, `fn`) without private bodies.
    pub public_symbols: Vec<SymbolFact>,
}

/// Compact public AST symbol record (no private bodies, zero absolute paths).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolFact {
    /// Symbol kind (`mod` | `trait` | `struct` | `enum` | `fn` | `use`).
    pub kind: String,
    /// Symbol name.
    pub name: String,
    /// Compact public signature (for `fn` / `trait`) or field summary.
    pub signature: String,
    /// Relative file path inside the repo.
    pub file: String,
    /// 1-based start line.
    pub line: u32,
}

/// Indexed SQL table summary.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableFact {
    /// Table name.
    pub name: String,
    /// Whether `org_id` tenant column is present.
    pub tenant_scoped: bool,
    /// Relative migration file path.
    pub file: String,
    /// 1-based start line.
    pub line: u32,
}

/// Metadata summary for Thin UI apps (`apps/aifina-client`, `apps/aifina-web`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiAppFact {
    /// App identifier (`aifina-client` | `aifina-web`).
    pub name: String,
    /// Stack kind (`flutter-native` | `vue3-ts`).
    pub stack: String,
    /// Relative root directory.
    pub relative_path: String,
    /// Sorted list of relative source files.
    pub source_files: Vec<String>,
}

/// Computes the deterministic `sourceTreeSha256` over all indexed files in `< 1s`.
pub fn compute_source_tree_sha256(repo_root: &Path) -> Result<String, CtxError> {
    Sources::discover(repo_root)?.digest(repo_root)
}

/// Builds the full deterministic [`AstFactsIndex`] from the repository AST, manifests, and DDL.
pub fn build_ast_facts(repo_root: &Path) -> Result<AstFactsIndex, CtxError> {
    let sources = Sources::discover(repo_root)?;
    let source_tree_sha256 = sources.digest(repo_root)?;

    struct RawCrate {
        rel_path: String,
        deps: Vec<String>,
        symbols: Vec<SymbolFact>,
    }

    let mut raw_crates: BTreeMap<String, RawCrate> = BTreeMap::new();
    for (crate_dir, rust_files) in sources.members {
        let crate_toml_path = crate_dir.join("Cargo.toml");
        let crate_toml_text = read_utf8(&crate_toml_path)?;
        let crate_toml: toml::Value =
            toml::from_str(&crate_toml_text).map_err(|e| CtxError::TomlParse {
                path: crate_toml_path.display().to_string(),
                detail: e.to_string(),
            })?;
        let pkg_name = crate_toml
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(toml::Value::as_str)
            .ok_or_else(|| CtxError::TomlParse {
                path: crate_toml_path.display().to_string(),
                detail: "missing [package].name".to_owned(),
            })?
            .to_owned();

        // Index normal dependencies for every target, including WASM-only hooks.
        let targets = crate_toml
            .get("target")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flat_map(toml::Table::values);
        let deps = std::iter::once(&crate_toml)
            .chain(targets)
            .filter_map(|section| section.get("dependencies")?.as_table())
            .flatten()
            .map(|(alias, spec)| {
                spec.get("package")
                    .and_then(toml::Value::as_str)
                    .unwrap_or(alias)
                    .to_owned()
            })
            .collect();

        let mut symbols = Vec::new();
        for rs_file in rust_files {
            let rel_file = relative_slash_path(repo_root, &rs_file)?;
            let content = read_utf8(&rs_file)?;
            let parsed: File = syn::parse_file(&content).map_err(|e| CtxError::AstParse {
                path: rel_file.clone(),
                detail: e.to_string(),
            })?;
            symbols::collect(&rel_file, &parsed, &mut symbols);
        }
        symbols.sort();
        symbols.dedup();

        let rel_crate_path = relative_slash_path(repo_root, &crate_dir)?;
        raw_crates.insert(
            pkg_name.clone(),
            RawCrate {
                rel_path: rel_crate_path,
                deps,
                symbols,
            },
        );
    }

    let ws_names: BTreeSet<String> = raw_crates.keys().cloned().collect();
    let mut reverse_deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for name in &ws_names {
        reverse_deps.insert(name.clone(), BTreeSet::new());
    }
    for (name, rc) in &raw_crates {
        for dep in &rc.deps {
            if ws_names.contains(dep)
                && let Some(set) = reverse_deps.get_mut(dep)
            {
                set.insert(name.clone());
            }
        }
    }

    let mut crates = Vec::with_capacity(raw_crates.len());
    for (name, rc) in raw_crates {
        let mut internal_deps: Vec<String> = rc
            .deps
            .into_iter()
            .filter(|d| ws_names.contains(d))
            .collect();
        internal_deps.sort();
        internal_deps.dedup();
        let dependents: Vec<String> = reverse_deps
            .get(&name)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        crates.push(CrateFacts {
            name,
            relative_path: rc.rel_path,
            dependencies: internal_deps,
            dependents,
            public_symbols: rc.symbols,
        });
    }

    let tables = sql_tables::collect(repo_root, &sources.migrations)?;
    let ui_apps = sources.apps;

    Ok(AstFactsIndex {
        schema_version: 1,
        source_tree_sha256,
        crates,
        tables,
        ui_apps,
    })
}

/// Writes `architecture/generated/ast-facts.json` atomically (`tmp` + `sync_all` + `rename`)
/// as byte-deterministic RFC 8785 JCS.
pub fn write_ast_facts_atomic(
    repo_root: &Path,
    facts: &AstFactsIndex,
) -> Result<PathBuf, CtxError> {
    let target = repo_root.join(AST_FACTS_REL_PATH);
    let parent = target.parent().ok_or_else(|| {
        CtxError::InvalidArgs(format!("invalid target path `{}`", target.display()))
    })?;
    std::fs::create_dir_all(parent).map_err(|e| CtxError::Io {
        path: parent.display().to_string(),
        source: e,
    })?;

    let jcs = canonicalize_jcs_string(facts).map_err(|e| CtxError::Json(e.to_string()))?;
    let pid = std::process::id();
    let tmp_path = parent.join(format!(".ast-facts.json.tmp.{pid}"));

    {
        let mut file = std::fs::File::create(&tmp_path).map_err(|e| CtxError::Io {
            path: tmp_path.display().to_string(),
            source: e,
        })?;
        file.write_all(jcs.as_bytes()).map_err(|e| CtxError::Io {
            path: tmp_path.display().to_string(),
            source: e,
        })?;
        file.sync_all().map_err(|e| CtxError::Io {
            path: tmp_path.display().to_string(),
            source: e,
        })?;
    }

    std::fs::rename(&tmp_path, &target).map_err(|e| CtxError::Io {
        path: target.display().to_string(),
        source: e,
    })?;
    Ok(target)
}

/// Verifies that `architecture/generated/ast-facts.json` exists, is valid RFC 8785 JCS,
/// and matches the current `sourceTreeSha256` (`< 1s`).
pub fn verify_freshness(repo_root: &Path) -> Result<String, CtxError> {
    let target = repo_root.join(AST_FACTS_REL_PATH);
    if !target.is_file() {
        return Err(CtxError::Stale(format!(
            "missing `{}`; run `aifina-ctx build`",
            target.display()
        )));
    }
    let raw = read_utf8(&target)?;
    let parsed: AstFactsIndex =
        serde_json::from_str(&raw).map_err(|e| CtxError::Json(e.to_string()))?;
    let expected_jcs =
        canonicalize_jcs_string(&parsed).map_err(|e| CtxError::Json(e.to_string()))?;
    if raw.strip_suffix('\n').unwrap_or(&raw) != expected_jcs {
        return Err(CtxError::Stale(
            "ast-facts.json is not canonical RFC 8785 JCS".to_owned(),
        ));
    }
    let current_sha = compute_source_tree_sha256(repo_root)?;
    if parsed.source_tree_sha256 != current_sha {
        return Err(CtxError::Stale(format!(
            "ast-facts.json sourceTreeSha256 `{}` != current tree `{current_sha}`",
            parsed.source_tree_sha256
        )));
    }
    Ok(current_sha)
}

/// Loads `architecture/generated/ast-facts.json` (fail-closed if missing or corrupt).
pub fn load_ast_facts(repo_root: &Path) -> Result<AstFactsIndex, CtxError> {
    let target = repo_root.join(AST_FACTS_REL_PATH);
    let raw = read_utf8(&target)?;
    serde_json::from_str(&raw).map_err(|e| CtxError::Json(e.to_string()))
}

fn read_utf8(path: &Path) -> Result<String, CtxError> {
    let bytes = std::fs::read(path).map_err(|e| CtxError::Io {
        path: path.display().to_string(),
        source: e,
    })?;
    String::from_utf8(bytes).map_err(|e| CtxError::Utf8 {
        path: path.display().to_string(),
        detail: e.to_string(),
    })
}
