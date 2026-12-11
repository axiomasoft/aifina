//! Qualification CLI dispatcher (`vopr`, `chaos`, `h10-coverage`/`h10-coverage-gate`)
//! synchronized with `tools/bin/aifina-gate.sh` `[6/6]` under `AGENTS.md` Rule 6 (0 mutation testing).

use std::path::{Path, PathBuf};

use aifina_chaos::{ChaosRunMode, ChaosScenarioId};
use aifina_vopr::{CampaignConfig, VoprSeed};

use crate::CiError;
use crate::h10_coverage_gate::{parse_min_coverage_bps, run_h10_coverage_gate};

fn opt(args: &[String], flag: &str) -> Result<Option<String>, CiError> {
    let pfx = format!("{flag}=");
    for (i, a) in args.iter().enumerate() {
        if let Some(v) = a.strip_prefix(&pfx) {
            return Ok(Some(v.to_owned()));
        }
        if a == flag {
            let v = args
                .get(i + 1)
                .ok_or_else(|| CiError::InvalidArgs(format!("`{flag}` needs value")))?;
            return Ok(Some(v.clone()));
        }
    }
    Ok(None)
}

fn parse_num<T: std::str::FromStr>(raw: Option<String>, def: T) -> Result<T, CiError>
where
    T::Err: ToString,
{
    match raw {
        Some(v) => v
            .parse()
            .map_err(|e: T::Err| CiError::InvalidArgs(e.to_string())),
        None => Ok(def),
    }
}

/// Dispatches `aifina-ci` qualification subcommands and explicitly rejects `mutation-gate`.
pub fn dispatch(repo_root: &Path, subcmd: &str, args: &[String]) -> Result<(), CiError> {
    match subcmd {
        "mutation-gate" => Err(CiError::InvalidArgs(
            "mutation-gate is prohibited by AGENTS.md Rule 6 (ZERO MUTATION TESTING)".into(),
        )),
        "vopr" => {
            let traces: u32 = parse_num(opt(args, "--traces")?, 20)?;
            let steps: usize = parse_num(opt(args, "--steps")?, 60)?;
            let (master_seed, steps) = match opt(args, "--seed")? {
                Some(raw) => {
                    let p = VoprSeed::parse_token(&raw, steps).map_err(CiError::InvalidArgs)?;
                    (p.seed, p.steps)
                }
                None => (0xA1F1_AA20_2600_0001, steps),
            };
            let cfg = CampaignConfig {
                traces,
                steps,
                master_seed,
                emit_seed_banner: true,
            };
            let rep = aifina_vopr::run_campaign(cfg).map_err(|e| CiError::Gate(e.to_string()))?;
            println!(
                "aifina-ci vopr: PASS (traces={}, steps={}, faults={})",
                rep.traces, rep.steps, rep.total_faults_injected
            );
            Ok(())
        }
        "chaos" => {
            let scenarios = if args.iter().any(|a| a == "--all") {
                ChaosScenarioId::ALL.to_vec()
            } else {
                let raw = opt(args, "--scenarios")?
                    .or(opt(args, "--scenario")?)
                    .unwrap_or_else(|| "F01..F15".into());
                ChaosScenarioId::parse_selector(&raw)
                    .map_err(|e| CiError::InvalidArgs(e.to_string()))?
            };
            let mode = match opt(args, "--mode")?.as_deref() {
                None | Some("fast" | "fast_core") => ChaosRunMode::FastCore,
                Some("full" | "full_qualification") => ChaosRunMode::FullQualification,
                Some(other) => return Err(CiError::InvalidArgs(format!("bad --mode `{other}`"))),
            };
            let jcs = aifina_chaos::run_suite(&scenarios, mode)
                .map_err(|e| CiError::Gate(e.to_string()))?
                .to_jcs_string()
                .map_err(|e| CiError::Jcs(e.to_string()))?;
            println!("{jcs}");
            Ok(())
        }
        "h10-coverage" | "h10-coverage-gate" => {
            let min_bps = parse_min_coverage_bps(
                &opt(args, "--min-coverage")?.unwrap_or_else(|| "0.90".into()),
            )?;
            let src_root = opt(args, "--src-root")?
                .map(PathBuf::from)
                .unwrap_or_else(|| repo_root.join("crates/aifina-rs/crates"));
            let lcov = opt(args, "--lcov")?.map(PathBuf::from);
            let rep = run_h10_coverage_gate(repo_root, &src_root, lcov.as_deref(), min_bps)?;
            println!(
                "aifina-ci h10-coverage-gate: PASS ({} bps >= {} bps, sha256={})",
                rep.lcov.coverage_bps, min_bps, rep.src_tree_sha256_after
            );
            Ok(())
        }
        other => Err(CiError::InvalidArgs(format!(
            "unknown qualification subcommand `{other}`"
        ))),
    }
}
