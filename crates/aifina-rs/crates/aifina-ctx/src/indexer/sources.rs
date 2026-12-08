use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use super::{UiAppFact, read_utf8, sql_tables};
use crate::{CtxError, relative_slash_path};

#[derive(Deserialize)]
struct WorkspaceManifest {
    workspace: Members,
}

#[derive(Deserialize)]
struct Members {
    members: Vec<String>,
}

pub(super) struct Sources {
    pub members: BTreeMap<PathBuf, Vec<PathBuf>>,
    pub migrations: Vec<PathBuf>,
    pub apps: Vec<UiAppFact>,
    inputs: BTreeSet<PathBuf>,
}

impl Sources {
    pub(super) fn discover(root: &Path) -> Result<Self, CtxError> {
        let workspace = root.join("crates/aifina-rs");
        let manifest = workspace.join("Cargo.toml");
        let declared: WorkspaceManifest =
            toml::from_str(&read_utf8(&manifest)?).map_err(|error| CtxError::TomlParse {
                path: manifest.display().to_string(),
                detail: error.to_string(),
            })?;
        let canonical_root = root.canonicalize().map_err(|source| CtxError::Io {
            path: root.display().to_string(),
            source,
        })?;
        let mut inputs = BTreeSet::from([manifest]);
        let mut members = BTreeMap::new();
        for member in declared.workspace.members {
            let candidate = workspace.join(member);
            let absolute = candidate.canonicalize().map_err(|source| CtxError::Io {
                path: candidate.display().to_string(),
                source,
            })?;
            let dir = root.join(relative_slash_path(&canonical_root, &absolute)?);
            inputs.insert(dir.join("Cargo.toml"));
            let mut rust_files = Vec::new();
            if dir.join("src").is_dir() {
                for entry in WalkDir::new(dir.join("src")) {
                    let entry = entry.map_err(|e| CtxError::InvalidArgs(e.to_string()))?;
                    if entry.file_type().is_file()
                        && entry.path().extension().is_some_and(|ext| ext == "rs")
                    {
                        rust_files.push(entry.into_path());
                    }
                }
            }
            rust_files.sort();
            inputs.extend(rust_files.iter().cloned());
            members.insert(dir, rust_files);
        }
        let migrations = sql_tables::migration_files(root)?;
        inputs.extend(migrations.iter().cloned());
        let mut apps = Vec::new();
        for (name, stack) in [
            ("aifina-client", "flutter-native"),
            ("aifina-web", "react19-ts"),
        ] {
            let relative_path = format!("apps/{name}");
            let path = root.join(&relative_path);
            if !path.is_dir() {
                continue;
            }
            let mut source_files = Vec::new();
            for entry in WalkDir::new(path).into_iter().filter_entry(|e| {
                !e.file_type().is_dir()
                    || !matches!(
                        e.file_name().to_str(),
                        Some(".dart_tool" | "build" | "node_modules" | "dist")
                    )
            }) {
                let entry = entry.map_err(|e| CtxError::InvalidArgs(e.to_string()))?;
                if entry.file_type().is_dir() {
                    continue;
                }
                let path = entry.path();
                if matches!(
                    path.extension().and_then(|v| v.to_str()),
                    Some("dart" | "ts" | "tsx")
                ) {
                    source_files.push(relative_slash_path(root, path)?);
                    inputs.insert(entry.into_path());
                } else if matches!(
                    entry.file_name().to_str(),
                    Some("pubspec.yaml" | "package.json")
                ) {
                    inputs.insert(entry.into_path());
                }
            }
            source_files.sort();
            apps.push(UiAppFact {
                name: name.into(),
                stack: stack.into(),
                relative_path,
                source_files,
            });
        }
        Ok(Self {
            members,
            migrations,
            apps,
            inputs,
        })
    }

    pub(super) fn digest(&self, root: &Path) -> Result<String, CtxError> {
        let mut tree = Sha256::new();
        for path in &self.inputs {
            let rel = relative_slash_path(root, path)?;
            let contents = std::fs::read(path).map_err(|source| CtxError::Io {
                path: rel.clone(),
                source,
            })?;
            tree.update(rel.as_bytes());
            tree.update(b"\0");
            tree.update(Sha256::digest(contents));
            tree.update(b"\n");
        }
        Ok(hex::encode(tree.finalize()))
    }
}
