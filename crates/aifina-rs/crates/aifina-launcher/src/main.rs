//! CLI entrypoint for `aifina-launcher` (4-role TUF `.aup` verification + `Slot A / Slot B` swap).

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use aifina_launcher::slot_ab_coordinator::{
    LauncherError, SlotAbCoordinator, WATCHDOG_TIMEOUT, detect_update_mode, load_slot_state,
};
use aifina_launcher::tuf_aup_bundle_verifier::{
    MAX_ONLINE_TIMESTAMP_TTL_SECS, TufClockMode, verify_and_fetch_aup,
};
use url::Url;

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let Some(cmd) = args.get(1).map(String::as_str) else {
        eprintln!("Usage: aifina-launcher <status|apply-update> [options]");
        return ExitCode::from(2);
    };

    match cmd {
        "status" => {
            let Some(state_dir) = arg_value(&args, "--state-dir") else {
                eprintln!("--state-dir is required");
                return ExitCode::from(2);
            };
            let state_path = PathBuf::from(state_dir).join("slot_state.json");
            match load_slot_state(&state_path) {
                Ok(state) => {
                    if let Ok(json) = serde_json::to_string(&state) {
                        println!("{json}");
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("{err}");
                    ExitCode::from(1)
                }
            }
        }
        "apply-update" => run_apply_update(&args).await,
        other => {
            eprintln!("unknown subcommand: {other}");
            ExitCode::from(2)
        }
    }
}

async fn run_apply_update(args: &[String]) -> ExitCode {
    let Some(state_dir_str) = arg_value(args, "--state-dir") else {
        eprintln!("--state-dir is required");
        return ExitCode::from(2);
    };
    let Some(root_json_path) = arg_value(args, "--root-json") else {
        eprintln!("--root-json is required");
        return ExitCode::from(2);
    };
    let Some(metadata_url_str) = arg_value(args, "--metadata-url") else {
        eprintln!("--metadata-url is required");
        return ExitCode::from(2);
    };
    let Some(targets_url_str) = arg_value(args, "--targets-url") else {
        eprintln!("--targets-url is required");
        return ExitCode::from(2);
    };
    let Some(target_rel) = arg_value(args, "--target") else {
        eprintln!("--target is required");
        return ExitCode::from(2);
    };
    let Some(candidate_ver_str) = arg_value(args, "--candidate-version") else {
        eprintln!("--candidate-version is required");
        return ExitCode::from(2);
    };
    let Some(db_path_str) = arg_value(args, "--db") else {
        eprintln!("--db is required");
        return ExitCode::from(2);
    };
    let candidate_bin_rel =
        arg_value(args, "--candidate-bin").unwrap_or_else(|| "aifina-app".to_owned());
    let policy_path = arg_value(args, "--policy").map(PathBuf::from);
    let watchdog_ms: u64 = arg_value(args, "--watchdog-ms")
        .and_then(|s| s.parse().ok())
        .unwrap_or(WATCHDOG_TIMEOUT.as_millis() as u64);
    let active_commands: usize = if has_flag(args, "--busy") { 1 } else { 0 };

    let state_dir = PathBuf::from(&state_dir_str);
    let update_mode = detect_update_mode(policy_path.as_deref());
    let coord = SlotAbCoordinator::new(&state_dir, update_mode, Duration::from_millis(watchdog_ms));

    if update_mode == aifina_launcher::slot_ab_coordinator::LauncherUpdateMode::ManagedOsPackage {
        eprintln!("{}", LauncherError::ManagedOsPackage);
        return ExitCode::from(0);
    }

    let state = match load_slot_state(&coord.state_file_path()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    };
    let Ok(current_semver) = semver::Version::parse(&state.active_version) else {
        eprintln!("invalid active_version in slot_state.json");
        return ExitCode::from(1);
    };
    let Ok(candidate_semver) = semver::Version::parse(&candidate_ver_str) else {
        eprintln!("invalid --candidate-version");
        return ExitCode::from(2);
    };
    let Ok(root_bytes) = std::fs::read(&root_json_path) else {
        eprintln!("failed to read --root-json");
        return ExitCode::from(1);
    };
    let Ok(metadata_url) = Url::parse(&metadata_url_str) else {
        eprintln!("invalid --metadata-url");
        return ExitCode::from(2);
    };
    let Ok(targets_url) = Url::parse(&targets_url_str) else {
        eprintln!("invalid --targets-url");
        return ExitCode::from(2);
    };

    let staging_aup = state_dir.join("staging").join("candidate.aup");
    let verified = match verify_and_fetch_aup(
        &root_bytes,
        metadata_url,
        targets_url,
        &target_rel,
        &current_semver,
        &candidate_semver,
        &staging_aup,
        TufClockMode::Online {
            max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
        },
    )
    .await
    {
        Ok(v) => v,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(42);
        }
    };

    match coord.apply_verified_bundle(
        &verified,
        &PathBuf::from(db_path_str),
        &candidate_bin_rel,
        active_commands,
    ) {
        Ok(outcome) => {
            println!(
                "ACTIVE_SLOT={:?} ACTIVE_VERSION={}",
                outcome.active_slot, outcome.active_version
            );
            ExitCode::SUCCESS
        }
        Err(LauncherError::CoreBusy(msg)) => {
            eprintln!("409 Busy: {msg}");
            ExitCode::from(49)
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(50)
        }
    }
}
