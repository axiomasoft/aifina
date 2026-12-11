//! `H10` Coverage & Source Tree Integrity Gate (`EXIT 12` on skip, `EXIT 15` on `src/` drift or `< min_bps`).
//! Strictly integer basis-point arithmetic (`0` floats) and zero mutation testing (`AGENTS.md` Rule 6).

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::zero_skip::scan_sources_for_test_skips;
use crate::{CiError, read_utf8_file, relative_slash_path};

/// Integer LCOV line coverage summary (`0..=10_000` basis points).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LcovSummary {
    /// Instrumented lines found (`LF`).
    pub lines_found: u64,
    /// Executed lines (`LH`).
    pub lines_hit: u64,
    /// Coverage ratio in integer basis points (`9000` == `90.00%`).
    pub coverage_bps: u32,
}

/// Verified `H10` gate output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct H10GateReport {
    /// Sorted `src/` `SHA-256` before coverage run.
    pub src_tree_sha256_before: String,
    /// Sorted `src/` `SHA-256` after coverage run.
    pub src_tree_sha256_after: String,
    /// Integer LCOV coverage summary.
    pub lcov: LcovSummary,
    /// Required floor in basis points.
    pub min_bps: u32,
}

fn cov(msg: impl ToString) -> CiError {
    CiError::CoverageGate(msg.to_string())
}

fn bad_arg(msg: impl ToString) -> CiError {
    CiError::InvalidArgs(msg.to_string())
}

/// Parses `"0.90"`, `"90%"`, or `"9000bps"` strictly in integer basis points (`0` floats).
pub fn parse_min_coverage_bps(raw: &str) -> Result<u32, CiError> {
    let s = raw.trim();
    if let Some(v) = s.strip_suffix("bps") {
        let bps: u32 = v.trim().parse().map_err(bad_arg)?;
        return (bps <= 10_000).then_some(bps).ok_or_else(|| bad_arg(raw));
    }
    if let Some(v) = s.strip_suffix('%') {
        let pct: u32 = v.trim().parse().map_err(bad_arg)?;
        return (pct <= 100)
            .then_some(pct * 100)
            .ok_or_else(|| bad_arg(raw));
    }
    let (w, f) = s.split_once('.').unwrap_or((s, ""));
    let valid =
        !w.is_empty() && f.len() <= 4 && w.bytes().chain(f.bytes()).all(|b| b.is_ascii_digit());
    if !valid {
        return Err(bad_arg(format!("invalid coverage ratio `{raw}`")));
    }
    let whole: u32 = w.parse().map_err(bad_arg)?;
    let mut padded = f.to_owned();
    while padded.len() < 4 {
        padded.push('0');
    }
    let frac: u32 = padded.parse().map_err(bad_arg)?;
    let bps = whole
        .checked_mul(10_000)
        .and_then(|x| x.checked_add(frac))
        .ok_or_else(|| bad_arg(raw))?;
    (bps <= 10_000).then_some(bps).ok_or_else(|| bad_arg(raw))
}

/// Computes deterministic lexicographically-sorted `SHA-256` over all `.rs` files under `root`.
pub fn compute_src_tree_sha256(root: &Path) -> Result<String, CiError> {
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for entry in WalkDir::new(root) {
        let entry = entry.map_err(cov)?;
        if entry.file_type().is_dir() {
            continue;
        }
        let p = entry.path();
        let s = p.to_string_lossy();
        if s.contains("/target/") || s.contains("/.git/") || s.contains("/node_modules/") {
            continue;
        }
        if p.extension().and_then(|e| e.to_str()) == Some("rs") {
            files.push((relative_slash_path(root, p)?, p.to_path_buf()));
        }
    }
    files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut hasher = Sha256::new();
    for (rel, path) in files {
        let bytes = std::fs::read(&path).map_err(|source| CiError::Io {
            path: path.display().to_string(),
            source,
        })?;
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        hasher.update(&bytes);
        hasher.update(b"\0");
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Parses an LCOV report using integer-only arithmetic (`0` floats; fails closed on `0` lines).
pub fn parse_lcov_integer(lcov_text: &str) -> Result<LcovSummary, CiError> {
    let (mut da_f, mut da_h, mut lf, mut lh) = (0u64, 0u64, 0u64, 0u64);
    for line in lcov_text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("DA:") {
            if let Some((_, hits_s)) = rest.split_once(',') {
                let hits: u64 = hits_s
                    .split(',')
                    .next()
                    .unwrap_or("0")
                    .parse()
                    .map_err(cov)?;
                da_f += 1;
                da_h += u64::from(hits > 0);
            }
        } else if let Some(v) = line.strip_prefix("LF:") {
            lf += v.parse::<u64>().map_err(cov)?;
        } else if let Some(v) = line.strip_prefix("LH:") {
            lh += v.parse::<u64>().map_err(cov)?;
        }
    }
    let (lines_found, lines_hit) = if da_f > 0 { (da_f, da_h) } else { (lf, lh) };
    if lines_found == 0 || lines_hit > lines_found {
        return Err(cov(format!(
            "invalid LCOV totals: {lines_hit}/{lines_found}"
        )));
    }
    let bps = (u128::from(lines_hit) * 10_000) / u128::from(lines_found);
    let coverage_bps = u32::try_from(bps).map_err(cov)?;
    Ok(LcovSummary {
        lines_found,
        lines_hit,
        coverage_bps,
    })
}

/// Enforces `src/` `SHA-256` before == after (`EXIT 15`), `zero-skip` (`EXIT 12`), and LCOV `>= min_bps` (`EXIT 15`).
pub fn verify_h10_coverage_gate<F>(
    src_root: &Path,
    min_bps: u32,
    produce_lcov: F,
) -> Result<H10GateReport, CiError>
where
    F: FnOnce() -> Result<String, CiError>,
{
    let before = compute_src_tree_sha256(src_root)?;
    let skips = scan_sources_for_test_skips(src_root)?;
    if !skips.is_empty() {
        return Err(CiError::ZeroSkip(skips.join("; ")));
    }
    let lcov_raw = produce_lcov()?;
    let after = compute_src_tree_sha256(src_root)?;
    if before != after {
        return Err(cov(format!("src/ SHA-256 drifted: {before} != {after}")));
    }
    let lcov = parse_lcov_integer(&lcov_raw)?;
    if lcov.coverage_bps < min_bps {
        return Err(cov(format!(
            "coverage {} bps < minimum {} bps",
            lcov.coverage_bps, min_bps
        )));
    }
    Ok(H10GateReport {
        src_tree_sha256_before: before,
        src_tree_sha256_after: after,
        lcov,
        min_bps,
    })
}

/// Runs `H10` against a supplied LCOV file or live `cargo llvm-cov --lcov`.
pub fn run_h10_coverage_gate(
    repo_root: &Path,
    src_root: &Path,
    lcov_file: Option<&Path>,
    min_bps: u32,
) -> Result<H10GateReport, CiError> {
    verify_h10_coverage_gate(src_root, min_bps, || {
        if let Some(p) = lcov_file {
            return read_utf8_file(p);
        }
        let manifest = repo_root.join("crates/aifina-rs/Cargo.toml");
        let out = Command::new("cargo")
            .args([
                "llvm-cov",
                "--manifest-path",
                &manifest.to_string_lossy(),
                "--lcov",
            ])
            .current_dir(repo_root)
            .output()
            .map_err(cov)?;
        if !out.status.success() {
            return Err(cov(String::from_utf8_lossy(&out.stderr)));
        }
        String::from_utf8(out.stdout).map_err(cov)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        EXIT_COVERAGE_GATE_FAILURE, EXIT_INVALID_CLI_OR_DAG, EXIT_ZERO_SKIP_VIOLATION,
        discover_repo_root, qualification_cli,
    };

    #[test]
    fn h10_src_sha256_zero_skip_lcov_bps_and_zero_mutation_policy()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(parse_min_coverage_bps("0.90")?, 9000);
        let dir = tempfile::tempdir()?;
        let rs = dir.path().join("lib.rs");
        std::fs::write(&rs, "pub fn ok() -> i64 { 42 }\n")?;
        let good = "SF:lib.rs\nLF:100\nLH:90\nend_of_record\n";
        let rep = verify_h10_coverage_gate(dir.path(), 9000, || Ok(good.into()))?;
        assert_eq!(
            (rep.src_tree_sha256_before, rep.lcov.coverage_bps),
            (rep.src_tree_sha256_after, 9000)
        );

        let drift = verify_h10_coverage_gate(dir.path(), 9000, || {
            std::fs::write(&rs, "pub fn ok() -> i64 { 43 }\n").map_err(cov)?;
            Ok(good.into())
        });
        assert_eq!(
            drift.err().map(|e| e.exit_code()),
            Some(EXIT_COVERAGE_GATE_FAILURE)
        );
        for bad in [
            "SF:lib.rs\nLF:10000\nLH:8999\nend_of_record\n",
            "SF:lib.rs\nLF:0\nLH:0\nend_of_record\n",
        ] {
            assert_eq!(
                verify_h10_coverage_gate(dir.path(), 9000, || Ok(bad.into()))
                    .err()
                    .map(|e| e.exit_code()),
                Some(EXIT_COVERAGE_GATE_FAILURE)
            );
        }
        let skip_rs = dir.path().join("skip.rs");
        std::fs::write(&skip_rs, "#[test]\n#[ignore]\nfn bad() {}\n")?;
        assert_eq!(
            verify_h10_coverage_gate(dir.path(), 9000, || Ok(good.into()))
                .err()
                .map(|e| e.exit_code()),
            Some(EXIT_ZERO_SKIP_VIOLATION)
        );
        std::fs::remove_file(&skip_rs)?;

        let repo = discover_repo_root()?;
        assert_eq!(
            qualification_cli::dispatch(&repo, "mutation-gate", &[])
                .err()
                .map(|e| e.exit_code()),
            Some(EXIT_INVALID_CLI_OR_DAG)
        );
        qualification_cli::dispatch(&repo, "vopr", &["--traces=2".into(), "--steps=10".into()])?;
        qualification_cli::dispatch(&repo, "chaos", &["--scenarios=F01".into()])?;
        let lcov_file = dir.path().join("cov.info");
        std::fs::write(&lcov_file, good)?;
        let h10_args = [
            "--min-coverage=0.90".into(),
            format!("--src-root={}", dir.path().display()),
            format!("--lcov={}", lcov_file.display()),
        ];
        qualification_cli::dispatch(&repo, "h10-coverage-gate", &h10_args)?;
        assert!(!repo.join("crates/aifina-rs/.config/mutants.toml").exists());
        assert!(!repo.join("crates/aifina-rs/.cargo/mutants.toml").exists());
        assert!(
            !repo
                .join("crates/aifina-rs/crates/aifina-ci/src/mutation_gate.rs")
                .exists()
        );
        Ok(())
    }
}
