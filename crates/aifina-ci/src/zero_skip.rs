//! Zero-Skip Policy Enforcer (`EXIT 12` on any `#[ignore]`, `skip: true`, `test.skip`, or `0` executed tests).

use std::path::Path;
use std::process::Command;

#[path = "zero_skip/workspace.rs"]
mod workspace;
use workspace::run_workspace_crate_by_crate;

use regex::Regex;
use syn::visit::{self, Visit};
use syn::{Attribute, ItemFn};
use walkdir::WalkDir;

use crate::{CiError, read_utf8_file, relative_slash_path};

/// Parsed summary of a test run.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ZeroSkipSummary {
    /// Total executed tests (`passed + failed`).
    pub executed: usize,
    /// Passed tests.
    pub passed: usize,
    /// Failed tests.
    pub failed: usize,
    /// Ignored or skipped tests.
    pub skipped: usize,
}

/// Scans Rust, Dart, and TS test sources under `scan_root` for `#[ignore]`, `skip:`, `test.skip`, `xit(`, `xtest(`.
pub fn scan_sources_for_test_skips(scan_root: &Path) -> Result<Vec<String>, CiError> {
    let mut violations = Vec::new();
    let dart_skip_re =
        Regex::new(r"(?i)\bskip\s*:").map_err(|e| CiError::ZeroSkip(e.to_string()))?;
    let js_skip_re = Regex::new(r"\b(?:test|it|describe)\.skip\s*\(|\bx(?:it|test)\s*\(")
        .map_err(|e| CiError::ZeroSkip(e.to_string()))?;

    let scanning_canary = scan_root
        .components()
        .any(|c| c.as_os_str() == "ci_canary_fixtures");

    for entry in WalkDir::new(scan_root).into_iter() {
        let entry = entry.map_err(|e| CiError::ZeroSkip(e.to_string()))?;
        if entry.file_type().is_dir() {
            continue;
        }
        let path = entry.path();
        let s = path.to_string_lossy();
        if s.contains("/target/")
            || s.contains("/.git/")
            || s.contains("/.dart_tool/")
            || s.contains("/node_modules/")
        {
            continue;
        }
        if !scanning_canary && s.contains("/tools/ci_canary_fixtures/") {
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        match ext {
            "rs" => {
                let rel = relative_slash_path(scan_root, path).unwrap_or_else(|_| s.into_owned());
                let content = read_utf8_file(path)?;
                let parsed = syn::parse_file(&content).map_err(|e| CiError::AstParse {
                    path: rel.clone(),
                    detail: e.to_string(),
                })?;
                let mut visitor = IgnoreAttrVisitor {
                    rel_path: &rel,
                    violations: &mut violations,
                };
                visitor.visit_file(&parsed);
            }
            "dart" if s.contains("_test.dart") => {
                let rel = relative_slash_path(scan_root, path).unwrap_or_else(|_| s.into_owned());
                let content = read_utf8_file(path)?;
                for (idx, line) in content.lines().enumerate() {
                    if dart_skip_re.is_match(line) {
                        violations.push(format!("{rel}:{} Dart `skip:` attribute", idx + 1));
                    }
                }
            }
            "ts" | "tsx" if s.contains(".test.") || s.contains(".spec.") => {
                let rel = relative_slash_path(scan_root, path).unwrap_or_else(|_| s.into_owned());
                let content = read_utf8_file(path)?;
                for (idx, line) in content.lines().enumerate() {
                    if js_skip_re.is_match(line) {
                        violations.push(format!("{rel}:{} TS/Vitest skip call", idx + 1));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(violations)
}

struct IgnoreAttrVisitor<'a> {
    rel_path: &'a str,
    violations: &'a mut Vec<String>,
}

impl<'ast> Visit<'ast> for IgnoreAttrVisitor<'_> {
    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        if has_ignore_attr(&node.attrs) {
            let line = node.sig.ident.span().start().line;
            self.violations.push(format!(
                "{}:{line} Rust test `{}` marked #[ignore]",
                self.rel_path, node.sig.ident
            ));
        }
        visit::visit_item_fn(self, node);
    }
}

fn has_ignore_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| attr.path().is_ident("ignore"))
}

/// Parses standard `cargo test` stdout (`test result: ok. N passed; M failed; K ignored; ...`)
/// AND JSON event lines (`{"type":"test","event":"ignored",...}` / `{"type":"suite",...}`).
pub fn parse_cargo_test_output(output: &str) -> Result<ZeroSkipSummary, CiError> {
    parse_cargo_test_with_mode(output, true)
}

fn parse_cargo_test_with_mode(
    output: &str,
    require_nonzero: bool,
) -> Result<ZeroSkipSummary, CiError> {
    let text_summary_re =
        Regex::new(r"test result: [a-zA-Z]+\.\s+(\d+) passed;\s+(\d+) failed;\s+(\d+) ignored;")
            .map_err(|e| CiError::ZeroSkip(e.to_string()))?;

    let mut summary = ZeroSkipSummary {
        executed: 0,
        passed: 0,
        failed: 0,
        skipped: 0,
    };
    let mut saw_suite = false;

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('{')
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
        {
            if val.get("type").and_then(|v| v.as_str()) == Some("suite")
                && val
                    .get("event")
                    .and_then(|v| v.as_str())
                    .is_some_and(|e| e == "ok" || e == "failed")
            {
                let passed =
                    usize::try_from(val.get("passed").and_then(|v| v.as_u64()).unwrap_or(0))
                        .unwrap_or(0);
                let failed =
                    usize::try_from(val.get("failed").and_then(|v| v.as_u64()).unwrap_or(0))
                        .unwrap_or(0);
                let ignored =
                    usize::try_from(val.get("ignored").and_then(|v| v.as_u64()).unwrap_or(0))
                        .unwrap_or(0);
                summary.passed += passed;
                summary.failed += failed;
                summary.skipped += ignored;
                summary.executed += passed + failed;
                saw_suite = true;
            }
            continue;
        }
        if let Some(caps) = text_summary_re.captures(trimmed) {
            let p: usize = caps
                .get(1)
                .map(|m| m.as_str())
                .unwrap_or("0")
                .parse()
                .map_err(|e| CiError::ZeroSkip(format!("invalid passed count: {e}")))?;
            let f: usize = caps
                .get(2)
                .map(|m| m.as_str())
                .unwrap_or("0")
                .parse()
                .map_err(|e| CiError::ZeroSkip(format!("invalid failed count: {e}")))?;
            let ig: usize = caps
                .get(3)
                .map(|m| m.as_str())
                .unwrap_or("0")
                .parse()
                .map_err(|e| CiError::ZeroSkip(format!("invalid ignored count: {e}")))?;
            summary.passed += p;
            summary.failed += f;
            summary.skipped += ig;
            summary.executed += p + f;
            saw_suite = true;
        }
    }

    if !saw_suite {
        return Err(CiError::ZeroSkip(
            "cargo test output contained zero test suite summaries".to_owned(),
        ));
    }
    enforce_summary(&summary, require_nonzero)?;
    Ok(summary)
}

fn enforce_summary(summary: &ZeroSkipSummary, require_nonzero: bool) -> Result<(), CiError> {
    if summary.skipped > 0 {
        return Err(CiError::ZeroSkip(format!(
            "{} test(s) were ignored/skipped",
            summary.skipped
        )));
    }
    if require_nonzero && summary.executed == 0 {
        return Err(CiError::ZeroSkip(
            "0 tests executed (vacuous pass is forbidden)".to_owned(),
        ));
    }
    if summary.failed > 0 {
        return Err(CiError::ZeroSkip(format!(
            "{} test(s) failed",
            summary.failed
        )));
    }
    Ok(())
}

/// Validates that a [`ZeroSkipSummary`] has `executed > 0`, `skipped == 0`, and `failed == 0`.
pub fn enforce_zero_skip_summary(summary: &ZeroSkipSummary) -> Result<(), CiError> {
    enforce_summary(summary, true)
}

/// Runs the `zero-skip` gate for the workspace (or a specified suite/report).
pub fn run_zero_skip_gate(
    repo_root: &Path,
    suite: &str,
    cargo_report_path: Option<&Path>,
) -> Result<ZeroSkipSummary, CiError> {
    // 1. Static scan for `#[ignore]` / `skip:` / `test.skip`
    let static_skips = scan_sources_for_test_skips(repo_root)?;
    if !static_skips.is_empty() {
        return Err(CiError::ZeroSkip(format!(
            "static test skip attribute(s) detected: {}",
            static_skips.join("; ")
        )));
    }

    // 2. If inspecting a synthetic or captured test report, parse & enforce directly.
    if let Some(report_path) = cargo_report_path {
        let raw = read_utf8_file(report_path)?;
        return parse_cargo_test_output(&raw);
    }

    // 3. Execute live `cargo test` for the requested suite (`dual-db` / `property` / `all`).
    let manifest = repo_root.join("Cargo.toml");
    let manifest_str = manifest.to_string_lossy().into_owned();
    if suite == "all" || suite == "workspace" {
        return run_workspace_crate_by_crate(repo_root, &manifest_str);
    }
    let mut args: Vec<&str> = vec!["test", "--manifest-path", &manifest_str];
    match suite {
        "dual-db" => {
            args.extend(["-p", "aifina-store-sqlite", "-p", "aifina-ports"]);
            if repo_root
                .join("crates/aifina-store-pg/Cargo.toml")
                .is_file()
            {
                args.extend(["-p", "aifina-store-pg"]);
            }
        }
        "property" => args.extend([
            "-p",
            "aifina-core",
            "-p",
            "aifina-ports",
            "-p",
            "aifina-api",
        ]),
        other => {
            return Err(CiError::InvalidArgs(format!(
                "unknown zero-skip suite `{other}` (expected dual-db|property|all)"
            )));
        }
    }
    let summary = run_cargo_test_args(repo_root, &args, true)?;
    enforce_zero_skip_summary(&summary)?;
    Ok(summary)
}

fn run_cargo_test_args(
    repo_root: &Path,
    args: &[&str],
    require_nonzero: bool,
) -> Result<ZeroSkipSummary, CiError> {
    let output = Command::new("cargo")
        .args(args)
        .current_dir(repo_root)
        .output()
        .map_err(|e| CiError::ZeroSkip(format!("failed to invoke cargo test: {e}")))?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.status.success() {
        return Err(CiError::ZeroSkip(format!(
            "cargo test ({}) failed with status {:?}:\n{}",
            args.join(" "),
            output.status.code(),
            combined
        )));
    }
    parse_cargo_test_with_mode(&combined, require_nonzero)
}

/// Runs the `zero-skip` gate with explicit `cargo test` arguments (e.g. `zero-skip -- -p ... --test ...`).
pub fn run_zero_skip_with_cargo_args(
    repo_root: &Path,
    extra_cargo_args: &[String],
) -> Result<ZeroSkipSummary, CiError> {
    if extra_cargo_args.is_empty() {
        return Err(CiError::InvalidArgs(
            "zero-skip -- requires at least one cargo test argument".to_owned(),
        ));
    }
    let static_skips = scan_sources_for_test_skips(repo_root)?;
    if !static_skips.is_empty() {
        return Err(CiError::ZeroSkip(format!(
            "static test skip attribute(s) detected: {}",
            static_skips.join("; ")
        )));
    }

    let manifest = repo_root.join("Cargo.toml");
    let manifest_str = manifest.to_string_lossy().into_owned();

    // Split multiple `-p <pkg> --test <name>` groups into separate cargo test invocations
    // because Cargo rejects `--test <name>` when any other `-p` crate lacks that target.
    let mut batches: Vec<Vec<String>> = Vec::new();
    let has_test_flag = extra_cargo_args
        .iter()
        .any(|a| a == "--test" || a.starts_with("--test="));
    let p_count = extra_cargo_args
        .iter()
        .filter(|a| a.as_str() == "-p" || a.as_str() == "--package")
        .count();
    if has_test_flag && p_count > 1 {
        let mut current: Vec<String> = Vec::new();
        for arg in extra_cargo_args {
            if (arg == "-p" || arg == "--package") && !current.is_empty() {
                batches.push(std::mem::take(&mut current));
            }
            current.push(arg.clone());
        }
        if !current.is_empty() {
            batches.push(current);
        }
    } else {
        batches.push(extra_cargo_args.to_vec());
    }

    let mut total = ZeroSkipSummary {
        executed: 0,
        passed: 0,
        failed: 0,
        skipped: 0,
    };
    for batch in batches {
        let mut args: Vec<String> = vec![
            "test".to_owned(),
            "--manifest-path".to_owned(),
            manifest_str.clone(),
        ];
        args.extend(batch);
        let output = Command::new("cargo")
            .args(&args)
            .current_dir(repo_root)
            .output()
            .map_err(|e| CiError::ZeroSkip(format!("failed to invoke cargo test: {e}")))?;
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if !output.status.success() {
            return Err(CiError::ZeroSkip(format!(
                "cargo test failed with status {:?}:\n{}",
                output.status.code(),
                combined
            )));
        }
        let s = parse_cargo_test_output(&combined)?;
        total.executed += s.executed;
        total.passed += s.passed;
        total.failed += s.failed;
        total.skipped += s.skipped;
    }
    enforce_zero_skip_summary(&total)?;
    Ok(total)
}
