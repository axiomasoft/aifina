//! Negative Canary Gate (`EXIT 11`, `< 10s`, 1:1 bijection on `(rule_code, relative_file, line ±0)`).
//!
//! Invokes `aifina-ci lint` as an external child process against `tools/ci_canary_fixtures/`,
//! verifies zero `#[allow(...)]` / `// ignore:` suppressions, verifies zero Flutter Web build
//! artifacts in the repo, and enforces exact bijection against `expected_canary_hits.json`.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

use walkdir::WalkDir;

use crate::{
    ALL_CANONICAL_RULES, CanaryExpectedHit, CanaryManifest, CiError, LintHit, read_utf8_file,
    relative_slash_path,
};

/// Executes the external-process canary gate against `fixtures_dir` and `expect_file`.
/// Returns `(elapsed_ms, verified_hit_count)` on success or `CiError::Canary` (`EXIT 11`).
pub fn run_canary_gate(
    repo_root: &Path,
    fixtures_dir: &Path,
    expect_file: &Path,
    min_expected_rules: usize,
) -> Result<(u128, usize), CiError> {
    let started = Instant::now();

    if !fixtures_dir.is_dir() {
        return Err(CiError::Canary(format!(
            "canary fixtures directory `{}` does not exist",
            fixtures_dir.display()
        )));
    }
    if !expect_file.is_file() {
        return Err(CiError::Canary(format!(
            "expected canary hits manifest `{}` does not exist",
            expect_file.display()
        )));
    }

    // 1. Fail if any canary fixture contains `#[allow(` or `// ignore:` suppression comments.
    verify_no_suppressions_in_fixtures(fixtures_dir)?;

    // 2. Verify zero Flutter Web artifacts in the repository.
    verify_no_flutter_web_artifacts(repo_root)?;

    // 3. Parse expected_canary_hits.json
    let expected_raw = read_utf8_file(expect_file)?;
    let expected_manifest: CanaryManifest = serde_json::from_str(&expected_raw).map_err(|e| {
        CiError::Canary(format!(
            "invalid expected_canary_hits.json `{}`: {e}",
            expect_file.display()
        ))
    })?;
    if expected_manifest.schema_version != 1 {
        return Err(CiError::Canary(format!(
            "expected_canary_hits.json schema_version must be 1, got {}",
            expected_manifest.schema_version
        )));
    }

    // 4. Run `aifina-ci lint --path <fixtures_dir> --json` as an external child process!
    let exe = std::env::current_exe().map_err(|e| {
        CiError::Canary(format!(
            "failed to resolve current aifina-ci executable: {e}"
        ))
    })?;
    let output = Command::new(&exe)
        .arg("lint")
        .arg("--path")
        .arg(fixtures_dir)
        .arg("--json")
        .output()
        .map_err(|e| CiError::Canary(format!("failed to spawn external aifina-ci lint: {e}")))?;

    // Note: `aifina-ci lint` exits 1 when violations are found (expected for negative canary fixtures!),
    // or 0 if somehow zero violations were found. Any other exit code or empty stdout is an internal failure.
    let status_code = output.status.code().unwrap_or(-1);
    if status_code != 0 && status_code != 1 {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CiError::Canary(format!(
            "external aifina-ci lint crashed with exit {status_code}: {stderr}"
        )));
    }

    let stdout = String::from_utf8(output.stdout).map_err(|e| {
        CiError::Canary(format!(
            "external aifina-ci lint emitted non-UTF-8 JSON: {e}"
        ))
    })?;
    let actual_hits: Vec<LintHit> = serde_json::from_str(&stdout).map_err(|e| {
        let stderr = String::from_utf8_lossy(&output.stderr);
        CiError::Canary(format!(
            "failed to parse external aifina-ci lint JSON output: {e}; stderr={stderr}"
        ))
    })?;

    // 5. Compare strict 1:1 bijection on `(rule_code, relative_file, line)`.
    let expected_set: BTreeSet<CanaryExpectedHit> =
        expected_manifest.hits.iter().cloned().collect();
    let actual_set: BTreeSet<CanaryExpectedHit> = actual_hits
        .iter()
        .map(|h| CanaryExpectedHit {
            line: h.line,
            relative_file: h.relative_file.clone(),
            rule_code: h.rule_code.clone(),
        })
        .collect();

    let missing: Vec<&CanaryExpectedHit> = expected_set.difference(&actual_set).collect();
    let unexpected: Vec<&CanaryExpectedHit> = actual_set.difference(&expected_set).collect();

    if !missing.is_empty() || !unexpected.is_empty() {
        return Err(CiError::Canary(format!(
            "canary bijection mismatch! missing={missing:?}, unexpected={unexpected:?}"
        )));
    }

    // 6. Verify all 17 canonical rules `L01..L17` fired at least once.
    let fired_rules: BTreeSet<&str> = actual_set.iter().map(|h| h.rule_code.as_str()).collect();
    let missing_canonical: Vec<&str> = ALL_CANONICAL_RULES
        .iter()
        .copied()
        .filter(|r| !fired_rules.contains(r))
        .collect();
    if !missing_canonical.is_empty() || fired_rules.len() < min_expected_rules {
        return Err(CiError::Canary(format!(
            "silent canary rule(s): missing canonical rules {missing_canonical:?} (fired={}, min={min_expected_rules})",
            fired_rules.len()
        )));
    }

    let elapsed_ms = started.elapsed().as_millis();
    if elapsed_ms >= 10_000 {
        return Err(CiError::Canary(format!(
            "canary gate exceeded 10s budget: {elapsed_ms} ms"
        )));
    }

    Ok((elapsed_ms, actual_set.len()))
}

fn verify_no_suppressions_in_fixtures(fixtures_dir: &Path) -> Result<(), CiError> {
    for entry in WalkDir::new(fixtures_dir).into_iter() {
        let entry = entry.map_err(|e| CiError::Canary(e.to_string()))?;
        if entry.file_type().is_dir() {
            continue;
        }
        let path = entry.path();
        if path.file_name().and_then(|n| n.to_str()) == Some("expected_canary_hits.json") {
            continue;
        }
        let content = read_utf8_file(path)?;
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.contains("#[allow(") || trimmed.contains("// ignore:") {
                let rel = relative_slash_path(fixtures_dir, path).unwrap_or_default();
                return Err(CiError::Canary(format!(
                    "forbidden lint suppression in canary fixture `{rel}:{}`",
                    idx + 1
                )));
            }
        }
    }
    Ok(())
}

fn verify_no_flutter_web_artifacts(repo_root: &Path) -> Result<(), CiError> {
    let client_dir = repo_root.join("apps/aifina-client");
    if !client_dir.is_dir() {
        return Ok(());
    }
    if client_dir.join("web").exists() {
        return Err(CiError::Canary(
            "forbidden Flutter Web directory `apps/aifina-client/web` detected".to_owned(),
        ));
    }
    for entry in WalkDir::new(&client_dir).into_iter() {
        let entry = entry.map_err(|e| CiError::Canary(e.to_string()))?;
        let path = entry.path();
        let s = path.to_string_lossy();
        if s.contains("/.dart_tool/") || s.contains("/build/") {
            continue;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && (name == "main_web.dart"
                || name == "flutter_bootstrap.js"
                || name.ends_with(".dart.js")
                || name.contains("skwasm"))
        {
            return Err(CiError::Canary(format!(
                "forbidden Flutter Web artifact `{}` detected",
                path.display()
            )));
        }
    }
    Ok(())
}
