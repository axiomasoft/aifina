//! Native launcher entrypoint. Seed per-user slots only once from the signed installer.
use std::fs;
use std::path::Path;
use std::process::Command;

use crate::desktop_update::recover;
use crate::release_compatibility::StartupPreflight;
use aifina_launcher::slot_ab_coordinator::{
    LauncherError, LauncherUpdateMode, SlotAbCoordinator, WATCHDOG_TIMEOUT,
};

pub(super) fn start() -> Result<(), LauncherError> {
    let io = |e: std::io::Error| LauncherError::Io(e.to_string());
    if cfg!(target_os = "linux") {
        return Command::new("/opt/aifina/aifina_client")
            .status()
            .map_err(io)?
            .success()
            .then_some(())
            .ok_or_else(|| LauncherError::Io("client failed".into()));
    }
    let mac = cfg!(target_os = "macos");
    let base = std::env::var_os(if mac { "HOME" } else { "LOCALAPPDATA" })
        .ok_or_else(|| LauncherError::Io("missing local profile".into()))?;
    let dir = Path::new(&base).join(if mac {
        "Library/Application Support/AiFina"
    } else {
        "AiFina"
    });
    let exe = std::env::current_exe().map_err(io)?;
    let parent = exe
        .parent()
        .ok_or_else(|| LauncherError::Io("launcher directory".into()))?;
    let resources = if mac {
        parent.join("../Resources")
    } else {
        parent.to_owned()
    };
    let coord =
        SlotAbCoordinator::new(&dir, LauncherUpdateMode::SelfManagedSlots, WATCHDOG_TIMEOUT);
    fs::create_dir_all(&dir).map_err(io)?;
    let lock = recover(&dir, &coord)?;
    let state = if coord.state_file_path().try_exists().map_err(io)? {
        coord.reconcile_state()?
    } else {
        let version = crate::release_compatibility::baseline(&resources)?;
        let slot = coord.slot_dir(aifina_launcher::slot_ab_coordinator::SlotId::SlotA);
        if slot.is_symlink() || dir.join("slots").is_symlink() {
            return Err(LauncherError::Io("invalid slot directory".into()));
        }
        fs::create_dir_all(&slot).map_err(io)?;
        let installed = if mac {
            Command::new("/usr/bin/ditto")
                .arg(resources.join("AiFinaClient.app"))
                .arg(slot.join("AiFinaClient.app"))
                .status()
                .map_err(io)?
                .success()
        } else {
            Command::new("robocopy.exe")
                .arg(resources.join("slot_a"))
                .arg(&slot)
                .args(["/E", "/XJ", "/R:1", "/W:1"])
                .status()
                .map_err(io)?
                .code()
                .is_some_and(|c| (0..8).contains(&c))
        };
        if !installed {
            return Err(LauncherError::Io("cannot install client slot".into()));
        }
        coord.initialize_baseline(&version)?
    };
    let slot = coord.slot_dir(state.active_slot);
    if mac {
        drop(lock);
        let status = Command::new("/usr/bin/open")
            .arg(slot.join("AiFinaClient.app"))
            .status()
            .map_err(io)?;
        if !status.success() {
            return Err(LauncherError::Io("cannot start AiFinaClient.app".into()));
        }
    } else {
        StartupPreflight::check_worker(&slot)?;
        let acl = Command::new("icacls.exe")
            .arg(&slot)
            .args([
                "/grant",
                "*S-1-15-2-1:(OI)(CI)(RX)",
                "*S-1-15-2-2:(OI)(CI)(RX)",
            ])
            .status()
            .map_err(io)?;
        if !acl.success() {
            return Err(LauncherError::Io("slot AppContainer ACL failed".into()));
        }
        drop(lock);
        let status = Command::new(slot.join("aifina_client.exe"))
            .current_dir(&slot)
            .status()
            .map_err(io)?;
        if !status.success() {
            return Err(LauncherError::Io(format!("client exited with {status}")));
        }
    }
    Ok(())
}
