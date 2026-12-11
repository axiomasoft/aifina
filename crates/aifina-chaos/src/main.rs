//! CLI entrypoint for `aifina-chaos` (`--all` | `--scenarios F01..F15` | `--mode fast|full`).

#![forbid(unsafe_code)]

use std::process::ExitCode;

use aifina_chaos::{ChaosError, ChaosRunMode, ChaosScenarioId, run_suite};

fn parse_args(args: &[String]) -> Result<(Vec<ChaosScenarioId>, ChaosRunMode), ChaosError> {
    let mut scenarios: Option<Vec<ChaosScenarioId>> = None;
    let mut mode = ChaosRunMode::FastCore;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if arg == "--all" {
            scenarios = Some(ChaosScenarioId::ALL.to_vec());
            continue;
        }
        let (flag, val) = match arg.split_once('=') {
            Some(pair) => pair,
            None => (
                arg.as_str(),
                it.next().map(String::as_str).ok_or_else(|| {
                    ChaosError::InvalidScenario(format!("missing value for {arg}"))
                })?,
            ),
        };
        match flag {
            "--scenarios" | "--scenario" => scenarios = Some(ChaosScenarioId::parse_selector(val)?),
            "--mode" => {
                mode = match val {
                    "fast" | "fast_core" => ChaosRunMode::FastCore,
                    "full" | "full_qualification" => ChaosRunMode::FullQualification,
                    other => {
                        return Err(ChaosError::InvalidScenario(format!("bad --mode `{other}`")));
                    }
                };
            }
            other => {
                return Err(ChaosError::InvalidScenario(format!(
                    "unknown arg `{other}`"
                )));
            }
        }
    }
    Ok((
        scenarios.unwrap_or_else(|| ChaosScenarioId::ALL.to_vec()),
        mode,
    ))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (scenarios, mode) = match parse_args(&args) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("aifina-chaos arg error: {err}");
            return ExitCode::from(2);
        }
    };
    match run_suite(&scenarios, mode).and_then(|r| r.to_jcs_string()) {
        Ok(jcs) => {
            println!("{jcs}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("aifina-chaos FAILED: {err}");
            ExitCode::FAILURE
        }
    }
}
