//! `aifina-ci` CLI binary entrypoint.
//!
//! Supports both `P1.7` short names and `safety/04 §5.2` `aifina-gate.sh` subcommands:
//! - `lint` / `lint-workspace`
//! - `canary` / `canary-gate` (`EXIT 11`)
//! - `zero-skip` / `test-zero-skip` (`EXIT 12`)
//! - `pooler-tx-lint`
//! - `json-schema` / `json-schema-gate`
//! - `jcs-gate`
//! - `verify-corpus-lock`
//! - `verify-write-set`
//! - `ddl-parity`
//! - `rls-mutations`, `statutory-gate`, `vopr`, `chaos`, `mutation-gate`, `h10-coverage-gate` (fail-closed until phase crate exists)

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use aifina_ci::canary_gate::run_canary_gate;
use aifina_ci::corpus_and_writeset::{
    check_workspace_dag_and_deny, verify_corpus_lock, verify_write_set,
};
use aifina_ci::jcs_gate::run_jcs_gate;
use aifina_ci::json_schema_gate::run_json_schema_gate;
use aifina_ci::pii_ledger_leak_gate::run_pii_ledger_leak_gate;
use aifina_ci::pooler_tx_lint::run_pooler_tx_lint;
use aifina_ci::rls_mutation_suite::{
    RlsMutationSuiteConfig, parse_mutations_spec, run_rls_mutation_suite,
};
use aifina_ci::rules::{lint_path, run_ddl_parity_check};
use aifina_ci::zero_skip::{run_zero_skip_gate, run_zero_skip_with_cargo_args};
use aifina_ci::{CiError, discover_repo_root};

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
            "usage: aifina-ci <lint|canary|zero-skip|pooler-tx-lint|json-schema|jcs-gate|verify-corpus-lock|verify-write-set|ddl-parity> [flags]".to_owned(),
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
        "rls-mutations" | "rls-mutation-suite" => {
            let raw_muts =
                parse_opt_value(rest, "--mutations")?.unwrap_or_else(|| "M01..M14".to_owned());
            let mutations = parse_mutations_spec(&raw_muts)?;
            let expect_killed: usize = match parse_opt_value(rest, "--expect-killed")? {
                Some(v) => v.parse().map_err(|e| {
                    CiError::InvalidArgs(format!("invalid --expect-killed `{v}`: {e}"))
                })?,
                None => mutations.len(),
            };
            let module_filter = parse_opt_value(rest, "--module")?;
            let json_out = rest.iter().any(|a| a == "--json");
            let cfg = RlsMutationSuiteConfig {
                mutations,
                expect_killed,
                module_filter,
            };
            let report = run_rls_mutation_suite(&repo_root, &cfg)?;
            if json_out {
                let canonical = aifina_core::canonicalize_jcs_string(&report)
                    .map_err(|e| CiError::Jcs(e.to_string()))?;
                println!("{canonical}");
            } else {
                for c in &report.catalog_checks {
                    println!("  [{}] PASS — {} ({})", c.id, c.name, c.detail);
                }
                for m in &report.mutants {
                    println!(
                        "  [{}] {} — {} ({})",
                        m.id,
                        if m.killed { "KILLED" } else { "SURVIVED" },
                        m.name,
                        m.detail
                    );
                }
                println!(
                    "aifina-ci {subcmd}: PASS ({}/{} catalog checks, {}/{} mutants killed in {} ms)",
                    report.catalog_checks.len(),
                    report.catalog_checks.len(),
                    report.killed_count,
                    report.mutants.len(),
                    report.elapsed_ms
                );
            }
            Ok(())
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
        "deny-check" => {
            let hits = check_workspace_dag_and_deny(&repo_root.join("crates/aifina-rs"))?;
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
