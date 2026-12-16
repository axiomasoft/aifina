use std::path::{Path, PathBuf};
use std::process::Command;

use super::{ZeroSkipSummary, enforce_zero_skip_summary, run_cargo_test_args};
use crate::CiError;

#[derive(serde::Deserialize)]
struct MetaOut {
    packages: Vec<MetaPkg>,
    target_directory: PathBuf,
}

#[derive(serde::Deserialize)]
struct MetaPkg {
    name: String,
    targets: Vec<MetaTarget>,
}

#[derive(serde::Deserialize)]
struct MetaTarget {
    name: String,
    kind: Vec<String>,
    #[serde(default)]
    doctest: bool,
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
}

fn prune_large_test_binaries(deps_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(deps_dir) else {
        return;
    };
    let mut hashes = Vec::new();
    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        if name.contains('.') || !entry.file_type().is_ok_and(|ft| ft.is_file()) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        #[cfg(unix)]
        let exec = std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0;
        #[cfg(not(unix))]
        let exec = true;
        if meta.len() > 15 * 1024 * 1024
            && exec
            && std::fs::remove_file(entry.path()).is_ok()
            && let Some((_, h)) = name.rsplit_once('-')
        {
            hashes.push(h.to_owned());
        }
    }
    if hashes.is_empty() {
        return;
    }
    if let Some(fp_dir) = deps_dir.parent().map(|d| d.join(".fingerprint"))
        && let Ok(fps) = std::fs::read_dir(fp_dir)
    {
        for fp in fps.flatten() {
            if fp.file_name().to_str().is_some_and(|s| {
                hashes
                    .iter()
                    .any(|h| s.strip_suffix(h).is_some_and(|p| p.ends_with('-')))
            }) {
                let _ = std::fs::remove_dir_all(fp.path());
            }
        }
    }
}

pub(super) fn run_workspace_crate_by_crate(
    repo_root: &Path,
    manifest_str: &str,
) -> Result<ZeroSkipSummary, CiError> {
    let out = Command::new("cargo")
        .args([
            "metadata",
            "--manifest-path",
            manifest_str,
            "--no-deps",
            "--format-version",
            "1",
        ])
        .current_dir(repo_root)
        .output()
        .map_err(|e| CiError::ZeroSkip(format!("failed to invoke cargo metadata: {e}")))?;
    if !out.status.success() {
        return Err(CiError::ZeroSkip(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    let meta: MetaOut = serde_json::from_slice(&out.stdout)
        .map_err(|e| CiError::ZeroSkip(format!("invalid cargo metadata JSON: {e}")))?;
    if meta.packages.is_empty() {
        return Err(CiError::ZeroSkip(
            "cargo metadata returned zero workspace crates".to_owned(),
        ));
    }
    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or(meta.target_directory);
    let deps_dir = target_dir.join("debug").join("deps");
    let count = meta.packages.len();
    let mut total = ZeroSkipSummary::default();
    for (idx, p) in meta.packages.iter().enumerate() {
        let has_doc = p.targets.iter().any(|t| {
            t.doctest
                && t.kind
                    .iter()
                    .any(|k| matches!(k.as_str(), "lib" | "rlib" | "proc-macro"))
        });
        let tests: Vec<&str> = p
            .targets
            .iter()
            .filter(|t| t.required_features.is_empty() && t.kind.iter().any(|k| k == "test"))
            .map(|t| t.name.as_str())
            .collect();
        let mut sum = ZeroSkipSummary::default();
        let mut run1 = |extra: &[&str]| -> Result<(), CiError> {
            let mut args = vec!["test", "--manifest-path", manifest_str];
            args.extend_from_slice(extra);
            let res = run_cargo_test_args(repo_root, &args, false);
            prune_large_test_binaries(&deps_dir);
            let s = res?;
            sum.executed += s.executed;
            sum.passed += s.passed;
            sum.failed += s.failed;
            sum.skipped += s.skipped;
            Ok(())
        };
        if tests.len() <= 2 {
            run1(&["-p", &p.name])?;
        } else {
            run1(&["-p", &p.name, "--lib", "--bins"])?;
            if has_doc {
                run1(&["-p", &p.name, "--doc"])?;
            }
            for t in tests {
                run1(&["-p", &p.name, "--test", t])?;
            }
        }
        eprintln!(
            "zero-skip [{}/{}] {}: {}",
            idx + 1,
            count,
            p.name,
            sum.passed
        );
        total.executed += sum.executed;
        total.passed += sum.passed;
        total.failed += sum.failed;
        total.skipped += sum.skipped;
    }
    enforce_zero_skip_summary(&total)?;
    Ok(total)
}
