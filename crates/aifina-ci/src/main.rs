//! `aifina-ci` CLI binary entrypoint.
//!
//! Supports both `P1.7` short names and `safety/04 §5.2` `aifina-gate.sh` subcommands:
//! - `lint` / `lint-workspace`
//! - `canary` / `canary-gate` (`EXIT 11`)
//! - `zero-skip` / `test-zero-skip` (`EXIT 12`)
//! - `flaky-report <run.log>...` (`EXIT 13`)
//! - `pooler-tx-lint`
//! - `json-schema` / `json-schema-gate`
//! - `jcs-gate`
//! - `verify-corpus-lock`
//! - `verify-write-set`
//! - `ddl-parity`
//! - `statutory-gate`
//! - `workspace-boundaries` (`R1..R8`, shrink-only exception list)

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use aifina_ci::canary_gate::run_canary_gate;
use aifina_ci::clean_core_gate::run_clean_core_gate;
use aifina_ci::corpus_and_writeset::{
    check_workspace_dag_and_deny, verify_corpus_lock, verify_write_set,
};
use aifina_ci::flaky_report::{build_report, parse_cargo_test_log};
use aifina_ci::jcs_gate::run_jcs_gate;
use aifina_ci::json_schema_gate::run_json_schema_gate;
use aifina_ci::pii_ledger_leak_gate::run_pii_ledger_leak_gate;
use aifina_ci::pooler_tx_lint::run_pooler_tx_lint;
use aifina_ci::rules::{lint_path, run_ddl_parity_check};
use aifina_ci::workspace_boundaries::{ALLOW_LIST, run_workspace_boundaries};
use aifina_ci::zero_skip::{run_zero_skip_gate, run_zero_skip_with_cargo_args};
use aifina_ci::{CiError, discover_repo_root, read_utf8_file};

fn main() -> ExitCode {
    match run_cli() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("aifina-ci ERROR: {err}");
            let code = u8::try_from(err.exit_code()).unwrap_or(1);
            ExitCode::from(code)
        }
    }
}

fn run_cli() -> Result<(), CiError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(subcmd) = args.first().map(String::as_str) else {
        return Err(CiError::InvalidArgs(
            "usage: aifina-ci <lint|canary|zero-skip|flaky-report|pooler-tx-lint|json-schema|jcs-gate|verify-corpus-lock|verify-write-set|ddl-parity|statutory-gate|workspace-boundaries|clean-core> [flags]".to_owned(),
        ));
    };
    let rest = &args[1..];
    let repo_root = discover_repo_root()?;

    match subcmd {
        "lint" | "lint-workspace" => {
            let path = parse_opt_value(rest, "--path")?
                .map(PathBuf::from)
                .unwrap_or_else(|| repo_root.clone());
            let json_out = rest.iter().any(|a| a == "--json");
            let hits = lint_path(&path)?;
            if json_out {
                let canonical = aifina_core::canonicalize_jcs_string(&hits)
                    .map_err(|e| CiError::Jcs(e.to_string()))?;
                println!("{canonical}");
            } else if !hits.is_empty() {
                for h in &hits {
                    eprintln!(
                        "[{}] {}:{} — {}",
                        h.rule_code, h.relative_file, h.line, h.message
                    );
                }
            } else {
                println!("aifina-ci lint: 0 violations");
            }
            if !hits.is_empty() {
                return Err(CiError::Gate(format!(
                    "{} lint violation(s) found",
                    hits.len()
                )));
            }
            Ok(())
        }
        "canary" | "canary-gate" => {
            let fixtures_dir = parse_opt_value(rest, "--fixtures-dir")?
                .map(PathBuf::from)
                .unwrap_or_else(|| repo_root.join("tools/ci_canary_fixtures"));
            let expect_file = parse_opt_value(rest, "--expect-file")?
                .map(PathBuf::from)
                .unwrap_or_else(|| fixtures_dir.join("expected_canary_hits.json"));
            let min_rules: usize = match parse_opt_value(rest, "--expect")? {
                Some(v) => v
                    .parse()
                    .map_err(|e| CiError::InvalidArgs(format!("invalid --expect `{v}`: {e}")))?,
                None => 17,
            };
            let (elapsed_ms, hit_count) =
                run_canary_gate(&repo_root, &fixtures_dir, &expect_file, min_rules)?;
            println!(
                "aifina-ci canary-gate: PASS ({hit_count} exact canary hits verified in {elapsed_ms} ms)"
            );
            Ok(())
        }
        "zero-skip" | "test-zero-skip" => {
            if let Some(sep_pos) = rest.iter().position(|a| a == "--") {
                let flag_args = &rest[..sep_pos];
                let cargo_args = &rest[sep_pos + 1..];
                let scan_root = parse_opt_value(flag_args, "--scan-dir")?
                    .map(PathBuf::from)
                    .unwrap_or_else(|| repo_root.clone());
                let summary = run_zero_skip_with_cargo_args(&scan_root, cargo_args)?;
                println!(
                    "aifina-ci zero-skip (custom): PASS (executed={}, passed={}, skipped={})",
                    summary.executed, summary.passed, summary.skipped
                );
                return Ok(());
            }
            let suite = parse_opt_value(rest, "--suite")?.unwrap_or_else(|| "all".to_owned());
            let _mode = parse_opt_value(rest, "--mode")?.unwrap_or_else(|| "fast".to_owned());
            let scan_root = parse_opt_value(rest, "--scan-dir")?
                .map(PathBuf::from)
                .unwrap_or_else(|| repo_root.clone());
            let cargo_report = parse_opt_value(rest, "--cargo-report")?.map(PathBuf::from);
            let summary = run_zero_skip_gate(&scan_root, &suite, cargo_report.as_deref())?;
            println!(
                "aifina-ci zero-skip ({suite}): PASS (executed={}, passed={}, skipped={})",
                summary.executed, summary.passed, summary.skipped
            );
            Ok(())
        }
        "flaky-report" => {
            let runs = rest
                .iter()
                .map(|path| {
                    let log = read_utf8_file(Path::new(path))?;
                    parse_cargo_test_log(&log)
                        .map_err(|e| CiError::FlakyTests(format!("{path}: {e}")))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let report = build_report(&runs)?;
            println!("{}", report.to_markdown());
            if report.is_clean() {
                Ok(())
            } else {
                Err(CiError::FlakyTests(format!(
                    "{} flaky and {} broken test(s) over {} runs",
                    report.flaky.len(),
                    report.broken.len(),
                    report.runs
                )))
            }
        }
        "pooler-tx-lint" => {
            let path = parse_opt_value(rest, "--path")?
                .map(PathBuf::from)
                .unwrap_or_else(|| repo_root.clone());
            let hits = run_pooler_tx_lint(&path)?;
            if !hits.is_empty() {
                for h in &hits {
                    eprintln!(
                        "[{}] {}:{} — {}",
                        h.rule_code, h.relative_file, h.line, h.message
                    );
                }
                return Err(CiError::Gate(format!(
                    "{} T13 pooler violation(s) found",
                    hits.len()
                )));
            }
            println!("aifina-ci pooler-tx-lint: 0 T13 violations");
            Ok(())
        }
        "workspace-boundaries" => {
            let report = run_workspace_boundaries(&repo_root)?;
            for key in &report.new {
                eprintln!("[new] {key}");
            }
            for key in &report.stale {
                eprintln!("[stale] {key} (fixed: remove it from {ALLOW_LIST})");
            }
            if !report.is_clean() {
                return Err(CiError::Gate(format!(
                    "{} new boundary violation(s), {} stale exception(s)",
                    report.new.len(),
                    report.stale.len()
                )));
            }
            println!(
                "aifina-ci workspace-boundaries: PASS ({} known exception(s) in {ALLOW_LIST})",
                report.found.len()
            );
            Ok(())
        }
        "clean-core" => {
            let report = run_clean_core_gate(&repo_root)?;
            println!(
                "aifina-ci clean-core: PASS ({} manifests, {} axioma-* files checked)",
                report.manifests_checked, report.axioma_files_checked
            );
            Ok(())
        }
        "json-schema" | "json-schema-gate" => {
            let count = run_json_schema_gate(&repo_root)?;
            println!("aifina-ci json-schema-gate: PASS ({count} Draft 2020-12 schemas verified)");
            Ok(())
        }
        "jcs-gate" => {
            let vectors: usize = match parse_opt_value(rest, "--vectors")? {
                Some(v) => v
                    .parse()
                    .map_err(|e| CiError::InvalidArgs(format!("invalid --vectors `{v}`: {e}")))?,
                None => 440,
            };
            let verified = run_jcs_gate(&repo_root, vectors)?;
            println!("aifina-ci jcs-gate: PASS ({verified} RFC 8785 vectors verified)");
            Ok(())
        }
        "verify-corpus-lock" => {
            let manifest = parse_opt_value(rest, "--manifest")?
                .map(PathBuf::from)
                .unwrap_or_else(|| repo_root.join("tools/statutory_harness/vectors.lock.json"));
            if let Some(total) = parse_opt_value(rest, "--expect-total")?
                && total != "324"
            {
                return Err(CiError::Corpus(format!(
                    "expected {total} vectors, statutory quota is 324"
                )));
            }
            verify_corpus_lock(&repo_root, &manifest)?;
            println!("aifina-ci verify-corpus-lock: PASS");
            Ok(())
        }
        "verify-write-set" => {
            let card = parse_opt_value(rest, "--card")?.ok_or_else(|| {
                CiError::InvalidArgs("verify-write-set requires --card=<path>".to_owned())
            })?;
            let extras = parse_multi_opt_values(rest, "--allow-extra-path")?;
            verify_write_set(&repo_root, PathBuf::from(card).as_path(), &extras, None)?;
            println!("aifina-ci verify-write-set: PASS");
            Ok(())
        }
        "ddl-parity" => {
            let count = run_ddl_parity_check(&repo_root)?;
            println!("aifina-ci ddl-parity: PASS ({count} reference migrations verified)");
            Ok(())
        }
        "pii-ledger-leak-gate" => {
            let report = run_pii_ledger_leak_gate(&repo_root)?;
            println!(
                "aifina-ci pii-ledger-leak-gate: PASS ({} SQL files, {} seeded rows, {} negative canaries caught, ledger/audit sha256={})",
                report.sql_files_scanned,
                report.seeded_rows_scanned,
                report.negative_canary_hits_caught,
                report.ledger_and_audit_sha256_hex
            );
            Ok(())
        }
        "statutory-gate" => statutory(&repo_root, rest),
        "deny-check" => {
            let hits = check_workspace_dag_and_deny(&repo_root)?;
            if !hits.is_empty() {
                for h in &hits {
                    eprintln!(
                        "[{}] {}:{} — {}",
                        h.rule_code, h.relative_file, h.line, h.message
                    );
                }
                return Err(CiError::Gate(format!(
                    "{} deny/DAG violation(s) found",
                    hits.len()
                )));
            }
            println!("aifina-ci deny-check: PASS (deny.toml + Cargo.lock + Kahn DAG clean)");
            Ok(())
        }
        "vopr" | "chaos" | "h10-coverage" | "h10-coverage-gate" | "mutation-gate" => {
            aifina_ci::qualification_cli::dispatch(&repo_root, subcmd, rest)
        }
        other => Err(CiError::InvalidArgs(format!(
            "unknown subcommand `{other}`"
        ))),
    }
}

fn parse_opt_value(args: &[String], flag: &str) -> Result<Option<String>, CiError> {
    let prefix = format!("{flag}=");
    let mut i = 0usize;
    while i < args.len() {
        let a = &args[i];
        if let Some(val) = a.strip_prefix(&prefix) {
            return Ok(Some(val.to_owned()));
        }
        if a == flag {
            let next = args
                .get(i + 1)
                .ok_or_else(|| CiError::InvalidArgs(format!("flag `{flag}` requires a value")))?;
            return Ok(Some(next.clone()));
        }
        i += 1;
    }
    Ok(None)
}

fn parse_multi_opt_values(args: &[String], flag: &str) -> Result<Vec<String>, CiError> {
    let prefix = format!("{flag}=");
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < args.len() {
        let a = &args[i];
        if let Some(val) = a.strip_prefix(&prefix) {
            out.push(val.to_owned());
        } else if a == flag {
            let next = args
                .get(i + 1)
                .ok_or_else(|| CiError::InvalidArgs(format!("flag `{flag}` requires a value")))?;
            out.push(next.clone());
            i += 1;
        }
        i += 1;
    }
    Ok(out)
}

fn statutory(root: &std::path::Path, args: &[String]) -> Result<(), CiError> {
    use aifina_ci::statutory_gate::{Holding, StatutoryVector};
    use sha2::Digest;
    use std::collections::{BTreeMap, BTreeSet};
    let invalid = |s: &str| CiError::InvalidArgs(s.to_owned());
    let mut flags = BTreeMap::new();
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let (key, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        let v = match key {
            "--all" | "--offline-xsd" if inline.is_none() => "",
            "--dbs" | "--mode" | "--family" | "--families" | "--filter" | "--expect-vectors"
            | "--up-to-phase" | "--target-phases" | "--parity-pack" => inline
                .or_else(|| args.next())
                .filter(|v| !v.is_empty() && !v.starts_with("--"))
                .ok_or_else(|| invalid(arg))?,
            "--shadow-uppsala" if inline.is_none() => "",
            _ => return Err(invalid(arg)),
        };
        if flags.insert(key, v).is_some() {
            return Err(invalid(arg));
        }
    }
    let get = |k: &str| flags.get(k).copied();
    let list = |k: &str| {
        get(k)
            .into_iter()
            .flat_map(|v| v.split(','))
            .collect::<BTreeSet<_>>()
    };
    let databases = get("--dbs")
        .unwrap_or("sqlite")
        .split(',')
        .collect::<Vec<_>>();
    if databases.iter().any(|d| !matches!(*d, "sqlite" | "pg"))
        || databases.iter().collect::<BTreeSet<_>>().len() != databases.len()
    {
        return Err(invalid("--dbs requires distinct sqlite or pg adapters"));
    }
    if get("--parity-pack").is_some_and(|p| p != "ae") {
        return Err(invalid("unknown parity pack"));
    }
    let default_mode = if get("--up-to-phase").is_some() {
        "full"
    } else {
        "fast"
    };
    let full = match get("--mode").unwrap_or(default_mode) {
        "fast" => flags.contains_key("--all"),
        "full" => true,
        _ => return Err(invalid("--mode must be fast or full")),
    };
    let phases = list("--target-phases");
    let ceiling = get("--up-to-phase");
    for p in phases.iter().copied().chain(ceiling) {
        if p.len() != 3
            || !p.starts_with('P')
            || !p[1..].bytes().all(|b| b.is_ascii_digit())
            || !("P01"..="P12").contains(&p)
        {
            return Err(invalid("invalid target phase"));
        }
    }
    let mut families = list("--families");
    families.extend(list("--family"));
    let expected: Option<usize> = get("--expect-vectors")
        .map(str::parse)
        .transpose()
        .map_err(|_| invalid("--expect-vectors requires a count"))?;
    let harness = root.join("tools/statutory_harness");
    let lock = harness.join("vectors.lock.json");
    verify_corpus_lock(root, &lock)?;
    #[derive(serde::Deserialize)]
    struct Lock {
        vectors: BTreeMap<String, String>,
    }
    let manifest: Lock = serde_json::from_str(&aifina_ci::read_utf8_file(&lock)?)
        .map_err(|e| CiError::Corpus(e.to_string()))?;
    let mut cases = Vec::new();
    let mut matching = 0;
    for (path, digest) in manifest.vectors {
        let raw = aifina_ci::read_utf8_file(&harness.join(&path))?;
        if hex::encode(sha2::Sha256::digest(raw.as_bytes())) != digest {
            return Err(CiError::Corpus(path));
        }
        let v: StatutoryVector =
            serde_json::from_str(&raw).map_err(|e| CiError::Corpus(e.to_string()))?;
        let (id, phase, family) = (v.id.as_str(), v.target_phase.as_str(), v.family.as_str());
        if (!phases.is_empty() && !phases.contains(phase))
            || ceiling.is_some_and(|last| phase > last)
            || (!families.is_empty()
                && !families.contains(family)
                && !families.contains(&family[..2]))
            || get("--filter").is_some_and(|pattern| !id.contains(pattern))
        {
            continue;
        }
        matching += 1;
        let id = v.id.clone();
        if let Some(case) = v.into_vat_example()? {
            cases.push(case);
        } else if full {
            return Err(CiError::Gate(format!(
                "full execution unavailable for {id}"
            )));
        }
    }
    if cases.is_empty() || expected.is_some_and(|n| n != cases.len()) {
        return Err(CiError::Gate(format!(
            "selection matched {matching}, executable VAT vectors {}, expected {expected:?}",
            cases.len()
        )));
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| CiError::Gate(e.to_string()))?;
    for db in databases {
        let holding = Holding::load(root, cases.clone())?;
        let count = if db == "sqlite" {
            runtime.block_on(aifina_ci::statutory_sqlite(holding))?
        } else {
            runtime.block_on(aifina_ci::statutory_postgres(holding))?
        };
        println!(
            "statutory-gate {db}: {count} sealed VAT vectors, 1 regional and 1 AE golden example passed ({matching} matched corpus entries)"
        );
    }
    Ok(())
}
