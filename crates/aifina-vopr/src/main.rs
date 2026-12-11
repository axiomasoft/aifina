//! CLI entry point for deterministic `aifina-vopr` simulation campaigns.

#![forbid(unsafe_code)]

use std::fmt::Write;
use std::process::ExitCode;

use aifina_vopr::{CampaignConfig, VoprSeed, run_campaign};

fn parse_args(args: &[String]) -> Result<CampaignConfig, String> {
    let (mut traces, mut steps) = (20u32, 60usize);
    let mut seed_raw = std::env::var("AIFINA_VOPR_SEED").ok();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (k, v) = match a.split_once('=') {
            Some((k, v)) => (k, v),
            None => (
                a.as_str(),
                it.next()
                    .map(String::as_str)
                    .ok_or_else(|| format!("missing value for {a}"))?,
            ),
        };
        match k {
            "--traces" => traces = v.parse().map_err(|e| format!("bad --traces: {e}"))?,
            "--steps" => steps = v.parse().map_err(|e| format!("bad --steps: {e}"))?,
            "--seed" => seed_raw = Some(v.to_owned()),
            _ => return Err(format!("unknown arg `{a}`")),
        }
    }
    let (master_seed, steps) = match seed_raw {
        Some(raw) if !raw.trim().is_empty() => {
            let p = VoprSeed::parse_token(&raw, steps)?;
            (p.seed, p.steps)
        }
        _ => (0xA1F1_AA20_2600_0001, steps),
    };
    Ok(CampaignConfig {
        traces,
        steps,
        master_seed,
        emit_seed_banner: true,
    })
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = match parse_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("aifina-vopr arg error: {e}");
            return ExitCode::from(2);
        }
    };
    match run_campaign(cfg) {
        Ok(rep) => {
            println!(
                "vopr ok: traces={} steps={} faults={}",
                rep.traces, rep.steps, rep.total_faults_injected
            );
            for (idx, d) in &rep.trace_digests {
                let mut hex = String::with_capacity(64);
                for b in d {
                    let _ = write!(&mut hex, "{b:02x}");
                }
                println!("trace[{idx:05}]={hex}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
