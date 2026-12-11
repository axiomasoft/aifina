//! Apply a vendor diff exactly once to a cached release source tree.
use std::{fs, path::Path, process::Command};

pub(crate) fn apply(source: &Path, patch: &Path) -> Result<(), String> {
    let contents = fs::read_to_string(patch).map_err(|e| format!("{}: {e}", patch.display()))?;
    if contents
        .lines()
        .all(|line| line.trim().is_empty() || line.starts_with('#'))
    {
        return Ok(());
    }

    let run = |args: &[&str]| {
        Command::new("patch")
            .current_dir(source)
            .args(["-p1", "--silent"])
            .args(args)
            .arg("-i")
            .arg(patch)
            .output()
            .map_err(|e| format!("failed to run patch for {}: {e}", patch.display()))
    };
    // --batch may reverse the requested direction when it sees an unapplied patch.
    // --force makes this probe test only whether the reverse diff applies.
    if run(&["--reverse", "--force", "--dry-run"])?
        .status
        .success()
    {
        return Ok(());
    }
    let applied = run(&["--forward", "--batch"])?;
    if !applied.status.success() {
        return Err(format!(
            "cannot apply {} ({}): {}{}",
            patch.display(),
            applied.status,
            String::from_utf8_lossy(&applied.stdout),
            String::from_utf8_lossy(&applied.stderr)
        ));
    }
    Ok(())
}
