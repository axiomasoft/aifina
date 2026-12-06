//! Deterministic AST indexing (`syn`), atomic JCS persistence, freshness verification,
//! `locate` (`<= 2560 B`), and `slice` (`<= 12288 B`, `< 150 ms`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use aifina_core::canonicalize_jcs_string;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use syn::visit::{self, Visit};
use syn::{
    File, FnArg, ItemEnum, ItemFn, ItemMod, ItemStruct, ItemTrait, PatType, ReturnType, TraitItem,
    Type, Visibility,
};
use walkdir::WalkDir;

use crate::{CtxError, MAX_LOCATE_BYTES, MAX_SLICE_BYTES, relative_slash_path};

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
    /// Relative directory inside the repository (e.g., `crates/aifina-rs/crates/aifina-ports`).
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
    /// Symbol kind (`mod` | `trait` | `struct` | `enum` | `fn`).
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
    /// Stack kind (`flutter-native` | `react19-ts`).
    pub stack: String,
    /// Relative root directory.
    pub relative_path: String,
    /// Sorted list of relative source files.
    pub source_files: Vec<String>,
}

/// Collects the deterministic sorted list of all indexed file paths relative to `repo_root`.
fn collect_indexed_files(repo_root: &Path) -> Result<Vec<PathBuf>, CtxError> {
    let mut files = BTreeSet::new();

    let ws_toml = repo_root.join("crates/aifina-rs/Cargo.toml");
    if !ws_toml.is_file() {
        return Err(CtxError::InvalidArgs(format!(
            "missing workspace Cargo.toml at `{}`",
            ws_toml.display()
        )));
    }
    files.insert(ws_toml.clone());

    let ws_text = read_utf8(&ws_toml)?;
    let ws_val: toml::Value = toml::from_str(&ws_text).map_err(|e| CtxError::TomlParse {
        path: ws_toml.display().to_string(),
        detail: e.to_string(),
    })?;
    let members = ws_val
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(toml::Value::as_array)
        .ok_or_else(|| CtxError::TomlParse {
            path: ws_toml.display().to_string(),
            detail: "missing [workspace].members".to_owned(),
        })?;

    let ws_dir = repo_root.join("crates/aifina-rs");
    for m in members {
        let rel_member = m.as_str().ok_or_else(|| CtxError::TomlParse {
            path: ws_toml.display().to_string(),
            detail: "non-string member in Cargo.toml".to_owned(),
        })?;
        let crate_dir = ws_dir.join(rel_member);
        let crate_toml = crate_dir.join("Cargo.toml");
        if crate_toml.is_file() {
            files.insert(crate_toml);
        }
        let src_dir = crate_dir.join("src");
        if src_dir.is_dir() {
            for entry in WalkDir::new(&src_dir).into_iter() {
                let entry = entry.map_err(|e| CtxError::InvalidArgs(e.to_string()))?;
                if entry.file_type().is_file()
                    && entry.path().extension().and_then(|e| e.to_str()) == Some("rs")
                {
                    files.insert(entry.path().to_path_buf());
                }
            }
        }
    }

    // Index migrations
    let mig_dir = repo_root.join("plan/examples/migrations");
    if mig_dir.is_dir() {
        for entry in WalkDir::new(&mig_dir).max_depth(1).into_iter() {
            let entry = entry.map_err(|e| CtxError::InvalidArgs(e.to_string()))?;
            if entry.file_type().is_file()
                && entry.path().extension().and_then(|e| e.to_str()) == Some("sql")
            {
                files.insert(entry.path().to_path_buf());
            }
        }
    }

    // Index UI app manifests and sources (`apps/aifina-client`, `apps/aifina-web`)
    for ui_rel in ["apps/aifina-client", "apps/aifina-web"] {
        let ui_dir = repo_root.join(ui_rel);
        if ui_dir.is_dir() {
            for entry in WalkDir::new(&ui_dir).into_iter() {
                let entry = entry.map_err(|e| CtxError::InvalidArgs(e.to_string()))?;
                if entry.file_type().is_dir() {
                    continue;
                }
                let p = entry.path();
                let s = p.to_string_lossy().replace('\\', "/");
                if s.contains("/.dart_tool/")
                    || s.contains("/build/")
                    || s.contains("/node_modules/")
                    || s.contains("/dist/")
                {
                    continue;
                }
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if matches!(ext, "dart" | "ts" | "tsx")
                    || matches!(name, "pubspec.yaml" | "package.json")
                {
                    files.insert(p.to_path_buf());
                }
            }
        }
    }

    Ok(files.into_iter().collect())
}

/// Computes the deterministic `sourceTreeSha256` over all indexed files in `< 1s`.
pub fn compute_source_tree_sha256(repo_root: &Path) -> Result<String, CtxError> {
    let files = collect_indexed_files(repo_root)?;
    let mut tree_hasher = Sha256::new();
    for path in files {
        let rel = relative_slash_path(repo_root, &path)?;
        let bytes = std::fs::read(&path).map_err(|e| CtxError::Io {
            path: rel.clone(),
            source: e,
        })?;
        let file_digest = Sha256::digest(&bytes);
        tree_hasher.update(rel.as_bytes());
        tree_hasher.update(b"\0");
        tree_hasher.update(file_digest);
        tree_hasher.update(b"\n");
    }
    Ok(hex::encode(tree_hasher.finalize()))
}

/// Builds the full deterministic [`AstFactsIndex`] from the repository AST, manifests, and DDL.
pub fn build_ast_facts(repo_root: &Path) -> Result<AstFactsIndex, CtxError> {
    let source_tree_sha256 = compute_source_tree_sha256(repo_root)?;

    let ws_dir = repo_root.join("crates/aifina-rs");
    let ws_toml = ws_dir.join("Cargo.toml");
    let ws_text = read_utf8(&ws_toml)?;
    let ws_val: toml::Value = toml::from_str(&ws_text).map_err(|e| CtxError::TomlParse {
        path: ws_toml.display().to_string(),
        detail: e.to_string(),
    })?;
    let members = ws_val
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(toml::Value::as_array)
        .ok_or_else(|| CtxError::TomlParse {
            path: ws_toml.display().to_string(),
            detail: "missing [workspace].members".to_owned(),
        })?;

    struct RawCrate {
        rel_path: String,
        deps: Vec<String>,
        symbols: Vec<SymbolFact>,
    }

    let mut raw_crates: BTreeMap<String, RawCrate> = BTreeMap::new();
    for m in members {
        let rel_member = m.as_str().ok_or_else(|| CtxError::TomlParse {
            path: ws_toml.display().to_string(),
            detail: "non-string workspace member".to_owned(),
        })?;
        let crate_dir = ws_dir.join(rel_member);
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

        let deps = crate_toml
            .get("dependencies")
            .and_then(toml::Value::as_table)
            .map(|t| t.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();

        let mut symbols = Vec::new();
        let src_dir = crate_dir.join("src");
        if src_dir.is_dir() {
            let mut rs_files = Vec::new();
            for entry in WalkDir::new(&src_dir).into_iter() {
                let entry = entry.map_err(|e| CtxError::InvalidArgs(e.to_string()))?;
                if entry.file_type().is_file()
                    && entry.path().extension().and_then(|e| e.to_str()) == Some("rs")
                {
                    rs_files.push(entry.path().to_path_buf());
                }
            }
            rs_files.sort();
            for rs_file in rs_files {
                let rel_file = relative_slash_path(repo_root, &rs_file)?;
                let content = read_utf8(&rs_file)?;
                let parsed: File = syn::parse_file(&content).map_err(|e| CtxError::AstParse {
                    path: rel_file.clone(),
                    detail: e.to_string(),
                })?;
                let mut visitor = PublicSymbolVisitor {
                    rel_file: &rel_file,
                    symbols: &mut symbols,
                };
                visitor.visit_file(&parsed);
            }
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

    let tables = collect_sql_tables(repo_root)?;
    let ui_apps = collect_ui_apps(repo_root)?;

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

/// `L1` Progressive Locate (`<= 2560` bytes): finds matching crates, public symbols, tables, and UI files.
pub fn locate_query(facts: &AstFactsIndex, query: &str) -> Result<String, CtxError> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Err(CtxError::InvalidArgs(
            "locate query must be non-empty".to_owned(),
        ));
    }

    let mut matches: Vec<serde_json::Value> = Vec::new();

    for c in &facts.crates {
        if c.name.to_ascii_lowercase().contains(&q) {
            matches.push(serde_json::json!({
                "kind": "crate",
                "name": c.name,
                "path": c.relative_path,
            }));
        }
        for sym in &c.public_symbols {
            if sym.name.to_ascii_lowercase().contains(&q)
                || sym.signature.to_ascii_lowercase().contains(&q)
            {
                matches.push(serde_json::json!({
                    "kind": sym.kind,
                    "crate": c.name,
                    "name": sym.name,
                    "file": sym.file,
                    "line": sym.line,
                }));
            }
        }
    }

    for t in &facts.tables {
        if t.name.to_ascii_lowercase().contains(&q) {
            matches.push(serde_json::json!({
                "kind": "table",
                "name": t.name,
                "file": t.file,
                "line": t.line,
            }));
        }
    }

    for app in &facts.ui_apps {
        if app.name.to_ascii_lowercase().contains(&q) {
            matches.push(serde_json::json!({
                "kind": "ui_app",
                "name": app.name,
                "path": app.relative_path,
            }));
        }
        for f in &app.source_files {
            if f.to_ascii_lowercase().contains(&q) {
                matches.push(serde_json::json!({
                    "kind": "ui_file",
                    "app": app.name,
                    "file": f,
                }));
            }
        }
    }

    // Truncate matches greedily so the canonical JCS output strictly fits `<= MAX_LOCATE_BYTES` (2560 B).
    let total_found = matches.len();
    let mut kept = Vec::new();
    for item in matches {
        kept.push(item);
        let probe = serde_json::json!({
            "query": query,
            "total": total_found,
            "matches": kept,
        });
        let candidate =
            canonicalize_jcs_string(&probe).map_err(|e| CtxError::Json(e.to_string()))?;
        if candidate.len() > MAX_LOCATE_BYTES {
            kept.pop();
            break;
        }
    }

    let final_obj = serde_json::json!({
        "query": query,
        "total": total_found,
        "matches": kept,
    });
    let out = canonicalize_jcs_string(&final_obj).map_err(|e| CtxError::Json(e.to_string()))?;
    if out.len() > MAX_LOCATE_BYTES {
        return Err(CtxError::InvalidArgs(format!(
            "locate response exceeded {MAX_LOCATE_BYTES} bytes"
        )));
    }
    Ok(out)
}

/// `L2` Progressive Slice (`<= 12288` bytes, `< 150 ms`): returns public signatures, traits,
/// DAG edges (`dependencies` + `dependents`), and related tables for `module_name` without private bodies.
pub fn slice_module(facts: &AstFactsIndex, module_name: &str) -> Result<String, CtxError> {
    let target = facts
        .crates
        .iter()
        .find(|c| {
            c.name == module_name
                || c.name == format!("aifina-{module_name}")
                || c.relative_path.ends_with(&format!("/{module_name}"))
        })
        .ok_or_else(|| {
            CtxError::InvalidArgs(format!(
                "unknown crate/module `{module_name}` in ast-facts.json"
            ))
        })?;

    // Prioritize traits, structs, enums, mods, then functions, fitting strictly within MAX_SLICE_BYTES.
    let mut ordered_syms = target.public_symbols.clone();
    ordered_syms.sort_by_key(|s| {
        let prio = match s.kind.as_str() {
            "trait" => 0u8,
            "struct" => 1,
            "enum" => 2,
            "mod" => 3,
            _ => 4,
        };
        (prio, s.file.clone(), s.line, s.name.clone())
    });

    let total_syms = ordered_syms.len();
    let mut kept_syms = Vec::new();
    for sym in ordered_syms {
        kept_syms.push(sym);
        let probe = serde_json::json!({
            "crate": target.name,
            "path": target.relative_path,
            "dependencies": target.dependencies,
            "dependents": target.dependents,
            "totalSymbols": total_syms,
            "symbols": kept_syms,
        });
        let encoded = canonicalize_jcs_string(&probe).map_err(|e| CtxError::Json(e.to_string()))?;
        if encoded.len() > MAX_SLICE_BYTES {
            kept_syms.pop();
            break;
        }
    }

    let final_slice = serde_json::json!({
        "crate": target.name,
        "path": target.relative_path,
        "dependencies": target.dependencies,
        "dependents": target.dependents,
        "totalSymbols": total_syms,
        "symbols": kept_syms,
    });
    let out = canonicalize_jcs_string(&final_slice).map_err(|e| CtxError::Json(e.to_string()))?;
    if out.len() > MAX_SLICE_BYTES {
        return Err(CtxError::InvalidArgs(format!(
            "slice output for `{module_name}` exceeded {MAX_SLICE_BYTES} bytes"
        )));
    }
    Ok(out)
}

struct PublicSymbolVisitor<'a> {
    rel_file: &'a str,
    symbols: &'a mut Vec<SymbolFact>,
}

impl<'ast> Visit<'ast> for PublicSymbolVisitor<'_> {
    fn visit_item_mod(&mut self, node: &'ast ItemMod) {
        if matches!(node.vis, Visibility::Public(_)) {
            self.symbols.push(SymbolFact {
                kind: "mod".to_owned(),
                name: node.ident.to_string(),
                signature: format!("pub mod {}", node.ident),
                file: self.rel_file.to_owned(),
                line: u32::try_from(node.ident.span().start().line).unwrap_or(1),
            });
        }
        visit::visit_item_mod(self, node);
    }

    fn visit_item_trait(&mut self, node: &'ast ItemTrait) {
        if matches!(node.vis, Visibility::Public(_)) {
            let methods: Vec<String> = node
                .items
                .iter()
                .filter_map(|it| match it {
                    TraitItem::Fn(m) => Some(m.sig.ident.to_string()),
                    _ => None,
                })
                .collect();
            self.symbols.push(SymbolFact {
                kind: "trait".to_owned(),
                name: node.ident.to_string(),
                signature: format!("pub trait {} {{ {} }}", node.ident, methods.join(", ")),
                file: self.rel_file.to_owned(),
                line: u32::try_from(node.ident.span().start().line).unwrap_or(1),
            });
        }
    }

    fn visit_item_struct(&mut self, node: &'ast ItemStruct) {
        if matches!(node.vis, Visibility::Public(_)) {
            self.symbols.push(SymbolFact {
                kind: "struct".to_owned(),
                name: node.ident.to_string(),
                signature: format!("pub struct {}", node.ident),
                file: self.rel_file.to_owned(),
                line: u32::try_from(node.ident.span().start().line).unwrap_or(1),
            });
        }
    }

    fn visit_item_enum(&mut self, node: &'ast ItemEnum) {
        if matches!(node.vis, Visibility::Public(_)) {
            let variants: Vec<String> = node
                .variants
                .iter()
                .take(8)
                .map(|v| v.ident.to_string())
                .collect();
            self.symbols.push(SymbolFact {
                kind: "enum".to_owned(),
                name: node.ident.to_string(),
                signature: format!("pub enum {} {{ {} }}", node.ident, variants.join(", ")),
                file: self.rel_file.to_owned(),
                line: u32::try_from(node.ident.span().start().line).unwrap_or(1),
            });
        }
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        if matches!(node.vis, Visibility::Public(_)) {
            let params: Vec<String> = node
                .sig
                .inputs
                .iter()
                .map(|arg| match arg {
                    FnArg::Receiver(_) => "self".to_owned(),
                    FnArg::Typed(PatType { ty, .. }) => compact_type(ty),
                })
                .collect();
            let ret = match &node.sig.output {
                ReturnType::Default => String::new(),
                ReturnType::Type(_, ty) => format!(" -> {}", compact_type(ty)),
            };
            self.symbols.push(SymbolFact {
                kind: "fn".to_owned(),
                name: node.sig.ident.to_string(),
                signature: format!("pub fn {}({}){ret}", node.sig.ident, params.join(", ")),
                file: self.rel_file.to_owned(),
                line: u32::try_from(node.sig.ident.span().start().line).unwrap_or(1),
            });
        }
    }
}

fn compact_type(ty: &Type) -> String {
    match ty {
        Type::Path(tp) => tp
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect::<Vec<_>>()
            .join("::"),
        Type::Reference(r) => format!("&{}", compact_type(&r.elem)),
        Type::Slice(s) => format!("[{}]", compact_type(&s.elem)),
        _ => "_".to_owned(),
    }
}

fn collect_sql_tables(repo_root: &Path) -> Result<Vec<TableFact>, CtxError> {
    let mut tables = Vec::new();
    let mig_dir = repo_root.join("plan/examples/migrations");
    if !mig_dir.is_dir() {
        return Ok(tables);
    }
    let mut sql_files = Vec::new();
    for entry in WalkDir::new(&mig_dir).max_depth(1).into_iter() {
        let entry = entry.map_err(|e| CtxError::InvalidArgs(e.to_string()))?;
        if entry.file_type().is_file()
            && entry.path().extension().and_then(|e| e.to_str()) == Some("sql")
        {
            sql_files.push(entry.path().to_path_buf());
        }
    }
    sql_files.sort();
    for path in sql_files {
        let rel = relative_slash_path(repo_root, &path)?;
        let content = read_utf8(&path)?;
        let mut current: Option<(u32, String, bool)> = None;
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            let low = trimmed.to_ascii_lowercase();
            if low.starts_with("create table ") {
                let after = low.trim_start_matches("create table ");
                let after = after.trim_start_matches("if not exists ");
                let after = after.trim_start_matches("public.");
                let name = after
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .next()
                    .unwrap_or("")
                    .to_owned();
                if !name.is_empty() {
                    current = Some((u32::try_from(idx + 1).unwrap_or(1), name, false));
                }
            }
            if let Some((start_line, ref name, ref mut has_org)) = current {
                if low.contains("org_id") {
                    *has_org = true;
                }
                if trimmed.contains(';') {
                    tables.push(TableFact {
                        name: name.clone(),
                        tenant_scoped: *has_org,
                        file: rel.clone(),
                        line: start_line,
                    });
                    current = None;
                }
            }
        }
    }
    tables.sort();
    tables.dedup();
    Ok(tables)
}

fn collect_ui_apps(repo_root: &Path) -> Result<Vec<UiAppFact>, CtxError> {
    let mut apps = Vec::new();
    for (name, stack, rel_dir) in [
        ("aifina-client", "flutter-native", "apps/aifina-client"),
        ("aifina-web", "react19-ts", "apps/aifina-web"),
    ] {
        let dir = repo_root.join(rel_dir);
        if !dir.is_dir() {
            continue;
        }
        let mut source_files = Vec::new();
        for entry in WalkDir::new(&dir).into_iter() {
            let entry = entry.map_err(|e| CtxError::InvalidArgs(e.to_string()))?;
            if entry.file_type().is_dir() {
                continue;
            }
            let p = entry.path();
            let s = p.to_string_lossy().replace('\\', "/");
            if s.contains("/.dart_tool/")
                || s.contains("/build/")
                || s.contains("/node_modules/")
                || s.contains("/dist/")
            {
                continue;
            }
            if matches!(
                p.extension().and_then(|e| e.to_str()),
                Some("dart" | "ts" | "tsx")
            ) {
                source_files.push(relative_slash_path(repo_root, p)?);
            }
        }
        source_files.sort();
        apps.push(UiAppFact {
            name: name.to_owned(),
            stack: stack.to_owned(),
            relative_path: rel_dir.to_owned(),
            source_files,
        });
    }
    Ok(apps)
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
