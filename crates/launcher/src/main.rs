//! CLI entrypoint for `aifina-launcher` (4-role TUF `.aup` verification + `Slot A / Slot B` swap).

#![forbid(unsafe_code)]

mod desktop_start;
mod desktop_update;
mod release_compatibility;

use desktop_update::{DesktopUpdate, TRIAL_TIMEOUT, recover};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use aifina_core::PrefixedUlid;
use aifina_launcher::slot_ab_coordinator::{
    LauncherError, LauncherUpdateMode, SlotAbCoordinator, WATCHDOG_TIMEOUT, detect_update_mode,
};
use aifina_launcher::tuf_aup_bundle_verifier::{
    MAX_ONLINE_TIMESTAMP_TTL_SECS, TufClockMode, TufTrustStore, verify_and_fetch_aup,
};
use url::Url;

struct StagingCleanupGuard(PathBuf);

impl Drop for StagingCleanupGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if (cfg!(target_os = "macos") && args.len() == 1)
        || args.get(1).is_some_and(|cmd| cmd == "start")
    {
        return desktop_start::start().map_or_else(update_error, |()| ExitCode::SUCCESS);
    }
    let Some(cmd) = args.get(1).map(String::as_str) else {
        eprintln!("Usage: aifina-launcher <start|init-trust|status|apply-update> [options]");
        return ExitCode::from(2);
    };

    match cmd {
        "init-trust" => run_init_trust(&args),
        "status" => {
            let Some(state_dir) = arg_value(&args, "--state-dir") else {
                eprintln!("--state-dir is required");
                return ExitCode::from(2);
            };
            let coord = SlotAbCoordinator::new(
                PathBuf::from(&state_dir),
                LauncherUpdateMode::SelfManagedSlots,
                WATCHDOG_TIMEOUT,
            );
            match recover(Path::new(&state_dir), &coord).and_then(|_lock| coord.reconcile_state()) {
                Ok(state) => {
                    if let Ok(json) = aifina_core::canonicalize_jcs_string(&state) {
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

fn run_init_trust(args: &[String]) -> ExitCode {
    let Some(state_dir_str) = arg_value(args, "--state-dir") else {
        eprintln!("--state-dir is required");
        return ExitCode::from(2);
    };
    let Some(root_json_path) = arg_value(args, "--root-json") else {
        eprintln!("--root-json is required");
        return ExitCode::from(2);
    };
    let Ok(root_bytes) = std::fs::read(&root_json_path) else {
        eprintln!("failed to read --root-json");
        return ExitCode::from(1);
    };
    let trust_store = TufTrustStore::new(PathBuf::from(state_dir_str));
    match trust_store.pin_initial_root(&root_bytes) {
        Ok(state) => {
            println!(
                "PINNED_ROOT_VERSION={} PINNED_ROOT_SHA256={}",
                state.pinned_root_version, state.pinned_root_sha256_hex
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(42)
        }
    }
}

async fn run_apply_update(args: &[String]) -> ExitCode {
    let Some(state_dir_str) = arg_value(args, "--state-dir") else {
        eprintln!("--state-dir is required");
        return ExitCode::from(2);
    };
    if arg_value(args, "--root-json").is_some() {
        eprintln!(
            "aifina.tuf.root_policy_rejected: --root-json override is forbidden on apply-update; pin trust root once via `init-trust`"
        );
        return ExitCode::from(42);
    }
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
    let clock_mode_str = arg_value(args, "--clock-mode").unwrap_or_else(|| "online".to_owned());
    let candidate_bin_rel =
        arg_value(args, "--candidate-bin").unwrap_or_else(|| "aifina-app".to_owned());
    let policy_path = arg_value(args, "--policy").map(PathBuf::from);
    let watchdog_ms: u64 = arg_value(args, "--watchdog-ms")
        .and_then(|s| s.parse().ok())
        .unwrap_or(WATCHDOG_TIMEOUT.as_millis() as u64);
    let busy = has_flag(args, "--busy");

    let state_dir = PathBuf::from(&state_dir_str);
    let update_mode = if cfg!(target_os = "linux") && Path::new("/opt/aifina/MANAGED_DEB").exists()
    {
        LauncherUpdateMode::ManagedOsPackage
    } else {
        detect_update_mode(policy_path.as_deref())
    };
    let coord = SlotAbCoordinator::new(
        &state_dir,
        update_mode,
        Duration::from_millis(watchdog_ms).min(TRIAL_TIMEOUT),
    );

    if update_mode == LauncherUpdateMode::ManagedOsPackage {
        eprintln!("{}", LauncherError::ManagedOsPackage);
        return ExitCode::from(0);
    }

    let _lock = match recover(&state_dir, &coord) {
        Ok(lock) => lock,
        Err(err) => return update_error(err),
    };
    let state = match coord.reconcile_state() {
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
    let trust_store = TufTrustStore::new(&state_dir);
    let (pinned_root_bytes, trust_state) = match trust_store.load_pinned() {
        Ok(loaded) => loaded,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(42);
        }
    };
    let clock_mode = match clock_mode_str.as_str() {
        "online" => TufClockMode::Online {
            max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
        },
        "air-gap" => TufClockMode::AirGap {
            last_seen_timestamp_version: trust_state.last_seen_timestamp_version,
        },
        other => {
            eprintln!("invalid --clock-mode '{other}' (expected 'online' or 'air-gap')");
            return ExitCode::from(2);
        }
    };
    let Ok(metadata_url) = Url::parse(&metadata_url_str) else {
        eprintln!("invalid --metadata-url");
        return ExitCode::from(2);
    };
    let Ok(targets_url) = Url::parse(&targets_url_str) else {
        eprintln!("invalid --targets-url");
        return ExitCode::from(2);
    };

    let Ok(staging_id) = PrefixedUlid::generate("stg") else {
        eprintln!("failed to generate unique staging identifier");
        return ExitCode::from(1);
    };
    let staging_aup = state_dir.join("staging").join(format!(
        "candidate_{}_{}.aup",
        std::process::id(),
        staging_id.as_str()
    ));
    let _staging_cleanup = StagingCleanupGuard(staging_aup.clone());
    let verified = match verify_and_fetch_aup(
        &pinned_root_bytes,
        metadata_url,
        targets_url,
        &target_rel,
        &current_semver,
        &candidate_semver,
        &staging_aup,
        clock_mode,
    )
    .await
    {
        Ok(v) => v,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(42);
        }
    };

    // Enforce monotonic root & timestamp versions across invocations and persist rotated trust root.
    if let Err(err) = trust_store.record_verified_bundle(&verified) {
        eprintln!("{err}");
        return ExitCode::from(42);
    }

    let update = DesktopUpdate {
        dir: &state_dir,
        coord: &coord,
        state,
    };
    match update.apply(
        &verified,
        &PathBuf::from(db_path_str),
        &candidate_bin_rel,
        busy,
    ) {
        Ok(outcome) => {
            println!(
                "ACTIVE_SLOT={:?} ACTIVE_VERSION={}",
                outcome.active_slot, outcome.active_version
            );
            ExitCode::SUCCESS
        }
        Err(err) => update_error(err),
    }
}

fn update_error(err: LauncherError) -> ExitCode {
    match err {
        LauncherError::CoreBusy(msg) => {
            eprintln!("409 Busy: {msg}");
            ExitCode::from(49)
        }
        err => {
            eprintln!("{err}");
            ExitCode::from(50)
        }
    }
}
