//! `R8`: a `#[path = "..."]` module attribute must stay inside its own crate directory.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use syn::visit::Visit;
use walkdir::WalkDir;

use super::Member;
use crate::{CiError, read_utf8_file};

pub(super) fn check(
    repo_root: &Path,
    members: &[Member],
    found: &mut BTreeSet<String>,
) -> Result<(), CiError> {
    for member in members {
        let walker = WalkDir::new(&member.dir).into_iter().filter_entry(|entry| {
            let nested_crate = entry.depth() > 0 && entry.path().join("Cargo.toml").is_file();
            entry.file_name() != "target" && !nested_crate
        });
        for entry in walker {
            let entry = entry.map_err(|e| CiError::Io {
                path: member.dir.display().to_string(),
                source: e.into(),
            })?;
            let file = entry.path();
            if file.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            for target in path_attributes(file)? {
                let base = file.parent().unwrap_or(file);
                if !normalize(&base.join(&target)).starts_with(normalize(&member.dir)) {
                    let rel = file.strip_prefix(repo_root).unwrap_or(file);
                    found.insert(format!("R8 {} #[path = \"{target}\"]", rel.display()));
                }
            }
        }
    }
    Ok(())
}

fn path_attributes(file: &Path) -> Result<Vec<String>, CiError> {
    let text = read_utf8_file(file)?;
    if !text.contains("#[path") {
        return Ok(Vec::new());
    }
    let parsed = syn::parse_file(&text).map_err(|e| CiError::AstParse {
        path: file.display().to_string(),
        detail: e.to_string(),
    })?;
    let mut visitor = PathAttrVisitor::default();
    visitor.visit_file(&parsed);
    Ok(visitor.targets)
}

#[derive(Default)]
struct PathAttrVisitor {
    targets: Vec<String>,
}

impl<'ast> Visit<'ast> for PathAttrVisitor {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        for attr in &item.attrs {
            if let syn::Meta::NameValue(nv) = &attr.meta
                && nv.path.is_ident("path")
                && let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(value),
                    ..
                }) = &nv.value
            {
                self.targets.push(value.value());
            }
        }
        syn::visit::visit_item_mod(self, item);
    }
}

/// Lexical normalisation: resolves `.` and `..` without touching the filesystem.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::normalize;

    #[test]
    fn normalize_resolves_parent_segments() {
        let crate_dir = Path::new("/r/crates/a");
        let inside = normalize(&crate_dir.join("src/../tests/x.rs"));
        let outside = normalize(&crate_dir.join("src/../../b/src/x.rs"));
        assert!(inside.starts_with(crate_dir));
        assert!(!outside.starts_with(crate_dir));
    }
}
