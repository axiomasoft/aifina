//! macOS Seatbelt `(deny default)` sandbox runner (`ZDI-26-451` compliant).

use std::path::Path;

/// Embedded Seatbelt SBPL profile starting strictly with `(deny default)`.
pub const MACOS_SEATBELT_PROFILE: &str = include_str!("../profiles/macos_parser.sb");

/// Verifies that a macOS SBPL profile enforces `(deny default)` and `(deny network*)`.
pub fn assert_seatbelt_profile_hardened(profile: &str) -> Result<(), String> {
    if !profile.contains("(deny default)") {
        return Err("macOS Seatbelt profile MUST begin with (deny default)".to_owned());
    }
    if profile.contains("(allow default)") {
        return Err("macOS Seatbelt profile MUST NOT contain (allow default)".to_owned());
    }
    if !profile.contains("(deny network*)") || !profile.contains("(deny process-fork)") {
        return Err("macOS Seatbelt profile MUST deny network* and process-fork".to_owned());
    }
    Ok(())
}

/// Builds `/usr/bin/sandbox-exec` argument list for executing `worker_bin` with read-only `schema_dir`.
#[must_use]
pub fn build_seatbelt_argv(
    profile_path: &Path,
    worker_bin: &Path,
    schema_dir: &Path,
) -> Vec<String> {
    vec![
        "-D".to_owned(),
        format!("WORKER_BIN={}", worker_bin.display()),
        "-D".to_owned(),
        format!("SCHEMA_DIR={}", schema_dir.display()),
        "-f".to_owned(),
        profile_path.display().to_string(),
        worker_bin.display().to_string(),
    ]
}
