//! Source files compiled only under `#[cfg(test)]` through out-of-line `mod name;` items.
//!
//! A `#[cfg(test)] mod tests;` in `seller_tax/mod.rs` makes `seller_tax/tests.rs` test code,
//! but the file itself carries no attribute, so a per-file scan would lint it as production
//! code. This pass follows the module declarations (including `#[path = "..."]`) and returns
//! every file reachable only through a test-gated module.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use syn::{Attribute, Item, Meta};

use crate::{CiError, read_utf8_file};

/// Returns the subset of `files` that is compiled only for tests.
pub(super) fn cfg_test_module_files(files: &[PathBuf]) -> Result<BTreeSet<PathBuf>, CiError> {
    let known: BTreeSet<&Path> = files.iter().map(PathBuf::as_path).collect();
    let mut children: BTreeMap<PathBuf, Vec<(PathBuf, bool)>> = BTreeMap::new();
    for file in files {
        if file.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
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
        found.retain(|(path, _)| known.contains(path.as_path()));
        children.insert(file.clone(), found);
    }

    let mut test_files = BTreeSet::new();
    let mut pending: Vec<PathBuf> = children
        .values()
        .flatten()
        .filter(|(_, is_test)| *is_test)
        .map(|(path, _)| path.clone())
        .collect();
    while let Some(file) = pending.pop() {
        if test_files.insert(file.clone())
            && let Some(nested) = children.get(&file)
        {
            pending.extend(nested.iter().map(|(path, _)| path.clone()));
        }
    }
    Ok(test_files)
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

/// `#[cfg(test)]` or `#[cfg(all(test, ...))]`; `any(test, ...)` also builds outside tests.
fn is_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| match &attr.meta {
        Meta::List(list) if list.path.is_ident("cfg") => {
            let tokens = list.tokens.to_string();
            tokens == "test" || tokens.starts_with("all (test ,") || tokens == "all (test)"
        }
        _ => false,
    })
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

/// Lexical normalisation of `.` and `..`, so `#[path = "../x.rs"]` matches the walked path.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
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
        write("lib.rs", "mod seller;\n#[cfg(not(test))]\nmod prod;\n")?;
        write("prod.rs", "")?;
        write(
            "seller.rs",
            "#[cfg(test)]\nmod tests;\n#[cfg(test)]\n#[path = \"seller_smoke.rs\"]\nmod smoke;\nmod nested;\n",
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
                "seller/tests/helper.rs",
                "seller/tests.rs",
                "seller_smoke.rs"
            ]
        );
        Ok(())
    }
}
