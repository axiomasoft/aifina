//! Source files compiled only under `#[cfg(test)]` through out-of-line `mod name;` items.
//!
//! A `#[cfg(test)] mod tests;` in `seller_tax/mod.rs` makes `seller_tax/tests.rs` test code,
//! but the file itself carries no attribute, so a per-file scan would lint it as production
//! code. This pass follows the module declarations (including `#[path = "..."]`) and returns
//! every file reachable only through a test-gated module.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use syn::{Attribute, Item, Meta};

use crate::{CiError, read_utf8_file};

/// Returns the subset of `files` that is compiled only for tests.
pub(super) fn cfg_test_module_files(files: &[PathBuf]) -> Result<BTreeSet<PathBuf>, CiError> {
    let mut norm_to_orig: BTreeMap<PathBuf, PathBuf> = BTreeMap::new();
    for file in files {
        if file.extension().is_some_and(|ext| ext == "rs") {
            norm_to_orig.insert(normalize(file), file.clone());
        }
    }

    let mut children: BTreeMap<PathBuf, Vec<(PathBuf, bool)>> = BTreeMap::new();
    for (norm_file, file) in &norm_to_orig {
        let text = read_utf8_file(file)?;
        if !text.contains("mod ") {
            continue;
        }
        let parsed = syn::parse_file(&text).map_err(|e| CiError::AstParse {
            path: file.display().to_string(),
            detail: e.to_string(),
        })?;
        let mut found = Vec::new();
        let file_dir = file.parent().unwrap_or(Path::new(""));
        collect(
            &parsed.items,
            file_dir,
            &module_dir(file),
            false,
            &mut found,
        );
        found.retain(|(path, _)| norm_to_orig.contains_key(path));
        children.insert(norm_file.clone(), found);
    }

    // Files reachable outside tests: entry roots (or files with no incoming `mod` edge)
    // and anything reachable from them along non-test `mod` edges.
    let has_incoming: BTreeSet<&Path> = children
        .values()
        .flatten()
        .map(|(path, _)| path.as_path())
        .collect();
    let mut prod_reachable: BTreeSet<PathBuf> = BTreeSet::new();
    let mut prod_pending: Vec<PathBuf> = norm_to_orig
        .keys()
        .filter(|path| !has_incoming.contains(path.as_path()) || is_prod_entry_root(path))
        .cloned()
        .collect();
    while let Some(file) = prod_pending.pop() {
        if prod_reachable.insert(file.clone())
            && let Some(nested) = children.get(&file)
        {
            prod_pending.extend(
                nested
                    .iter()
                    .filter(|(_, is_test)| !*is_test)
                    .map(|(path, _)| path.clone()),
            );
        }
    }

    let mut test_reachable = BTreeSet::new();
    let mut test_pending: Vec<PathBuf> = children
        .values()
        .flatten()
        .filter(|(_, is_test)| *is_test)
        .map(|(path, _)| path.clone())
        .collect();
    while let Some(file) = test_pending.pop() {
        if test_reachable.insert(file.clone())
            && let Some(nested) = children.get(&file)
        {
            test_pending.extend(nested.iter().map(|(path, _)| path.clone()));
        }
    }

    Ok(test_reachable
        .difference(&prod_reachable)
        .filter_map(|norm| norm_to_orig.get(norm).cloned())
        .collect())
}

fn is_prod_entry_root(file: &Path) -> bool {
    let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let parent = file
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("");
    matches!(name, "lib.rs" | "main.rs" | "build.rs")
        || matches!(parent, "bin" | "examples" | "benches")
}

/// Directory that holds the files of modules declared at the top level of `file`.
fn module_dir(file: &Path) -> PathBuf {
    let dir = file.parent().unwrap_or(Path::new(""));
    let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let parent = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let is_dir_owner = matches!(name, "mod.rs" | "lib.rs" | "main.rs" | "build.rs")
        || matches!(parent, "tests" | "examples" | "benches" | "bin");
    match file.file_stem() {
        Some(stem) if !is_dir_owner => dir.join(stem),
        _ => dir.to_path_buf(),
    }
}

/// `file_dir` resolves `#[path]` on top-level items; `mod_dir` resolves plain `mod name;`.
fn collect(
    items: &[Item],
    file_dir: &Path,
    mod_dir: &Path,
    inherited_test: bool,
    out: &mut Vec<(PathBuf, bool)>,
) {
    for item in items {
        let Item::Mod(module) = item else { continue };
        let is_test = inherited_test || is_cfg_test(&module.attrs);
        let name = module.ident.to_string();
        let path_attr = path_attribute(&module.attrs);
        match &module.content {
            None => {
                let target = match &path_attr {
                    Some(path) => file_dir.join(path),
                    None => {
                        let flat = mod_dir.join(format!("{name}.rs"));
                        if flat.is_file() {
                            flat
                        } else {
                            mod_dir.join(&name).join("mod.rs")
                        }
                    }
                };
                out.push((normalize(&target), is_test));
            }
            Some((_, nested)) => {
                let nested_dir = path_attr.map_or_else(|| mod_dir.join(&name), |p| mod_dir.join(p));
                collect(nested, &nested_dir, &nested_dir, is_test, out);
            }
        }
    }
}

/// `#[cfg(test)]` or `#[cfg(all(..., test, ...))]`; `any(test, ...)` and `not(test)` also
/// build outside tests and return `false`.
fn is_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("cfg") {
            return false;
        }
        let mut requires_test = false;
        let parsed = attr.parse_nested_meta(|meta| {
            requires_test |= cfg_meta_requires_test(&meta)?;
            Ok(())
        });
        parsed.is_ok() && requires_test
    })
}

fn cfg_meta_requires_test(meta: &syn::meta::ParseNestedMeta<'_>) -> syn::Result<bool> {
    if meta.path.is_ident("test")
        && !meta.input.peek(syn::Token![=])
        && !meta.input.peek(syn::token::Paren)
    {
        return Ok(true);
    }
    if meta.path.is_ident("all") && meta.input.peek(syn::token::Paren) {
        let mut found = false;
        meta.parse_nested_meta(|inner| {
            found |= cfg_meta_requires_test(&inner)?;
            Ok(())
        })?;
        return Ok(found);
    }
    if meta.input.peek(syn::Token![=]) {
        let _ = meta.value()?.parse::<syn::Expr>()?;
    } else if meta.input.peek(syn::token::Paren) {
        let content;
        syn::parenthesized!(content in meta.input);
        let _ = content.parse::<proc_macro2::TokenStream>()?;
    }
    Ok(false)
}

fn path_attribute(attrs: &[Attribute]) -> Option<String> {
    attrs.iter().find_map(|attr| match &attr.meta {
        Meta::NameValue(nv) if nv.path.is_ident("path") => match &nv.value {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(value),
                ..
            }) => Some(value.value()),
            _ => None,
        },
        _ => None,
    })
}

/// Lexical normalisation of `.` and `..`, so `#[path = "../x.rs"]` and `./` roots match.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                None | Some(Component::ParentDir | Component::CurDir) => {
                    out.push(Component::ParentDir);
                }
            },
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::cfg_test_module_files;

    #[test]
    fn follows_out_of_line_and_path_test_modules() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("src");
        fs::create_dir_all(src.join("seller/nested"))?;
        let write = |rel: &str, body: &str| fs::write(src.join(rel), body);
        write(
            "lib.rs",
            concat!(
                "mod seller;\n",
                "mod shared;\n",
                "#[cfg(not(test))]\nmod prod;\n",
                "#[cfg(any(test, feature = \"extra\"))]\nmod dual;\n",
                "#[cfg(all(feature = \"extra\", test))]\nmod gated;\n",
            ),
        )?;
        write("prod.rs", "")?;
        write("shared.rs", "")?;
        write("dual.rs", "")?;
        write("gated.rs", "")?;
        write(
            "seller.rs",
            concat!(
                "#[cfg(test)]\nmod tests;\n",
                "#[cfg(test)]\n#[path = \"seller_smoke.rs\"]\nmod smoke;\n",
                "#[cfg(test)]\n#[path = \"shared.rs\"]\nmod shared_test;\n",
                "mod nested;\n",
            ),
        )?;
        write("seller/tests.rs", "mod helper;\n")?;
        write("seller_smoke.rs", "")?;
        write("seller/nested/mod.rs", "")?;
        fs::create_dir_all(src.join("seller/tests"))?;
        write("seller/tests/helper.rs", "")?;
        let files: Vec<_> = walkdir::WalkDir::new(&src)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file())
            .map(|e| e.into_path())
            .collect();
        let tests = cfg_test_module_files(&files)?;
        let rel: Vec<_> = tests
            .iter()
            .filter_map(|p| p.strip_prefix(&src).ok())
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        // `BTreeSet<PathBuf>` orders by component, so `seller/tests/..` precedes `seller/tests.rs`.
        assert_eq!(
            rel,
            [
                "gated.rs",
                "seller/tests/helper.rs",
                "seller/tests.rs",
                "seller_smoke.rs"
            ]
        );
        Ok(())
    }

    #[test]
    fn matches_curdir_walk_paths() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("src");
        fs::create_dir_all(&src)?;
        fs::write(src.join("lib.rs"), "#[cfg(test)]\nmod tests;\n")?;
        fs::write(src.join("tests.rs"), "")?;
        let dot_lib = src.join(".").join("lib.rs");
        let dot_tests = src.join(".").join("tests.rs");
        let files = vec![dot_lib, dot_tests.clone()];
        let found = cfg_test_module_files(&files)?;
        assert!(found.contains(&dot_tests));
        assert_eq!(found.len(), 1);
        Ok(())
    }
}
