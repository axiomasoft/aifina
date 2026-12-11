//! 3-OS Sandbox Matrix for `RegHub` `third_party_isolated_proc` plugins: Linux `bwrap`
//! (`--ro-bind <pkg_ro_dir> /app`, `--tmpfs /run`, `SIGKILL`) vs Windows/macOS fail-closed
//! (`ERR_SANDBOX_OS_UNSUPPORTED`).

use std::ffi::OsString;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use crate::bwrap_runner::{BWRAP_MANDATORY_ARGS, assert_bwrap_argv_hardened};

/// Canonical fail-closed error code on Windows and macOS.
pub const ERR_SANDBOX_OS_UNSUPPORTED: &str = "ERR_SANDBOX_OS_UNSUPPORTED";
/// Barrier-3 shared runtime flag: graceful drain.
pub const FLAG_DRAINING: u8 = 1;
/// Barrier-3 shared runtime flag: immediate `SIGKILL` to process group.
pub const FLAG_HARD_REVOKED: u8 = 2;

/// Target host OS evaluated by the 3-OS Sandbox Matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetOs {
    /// Linux host (`bwrap` + `seccomp-bpf` + cgroup v2).
    Linux,
    /// Windows host (fail-closed `ERR_SANDBOX_OS_UNSUPPORTED`).
    Windows,
    /// macOS host (fail-closed `ERR_SANDBOX_OS_UNSUPPORTED`).
    MacOs,
}
impl TargetOs {
    /// Compile-time target OS.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Windows
        }
    }
}

/// Launch descriptor for an isolated Linux `third_party_isolated_proc` plugin worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsolatedProcSpec {
    /// Module identifier.
    pub module_id: String,
    /// Read-only host package directory (bound to `/app`).
    pub pkg_ro_dir: PathBuf,
    /// In-sandbox entry binary path under `/app`.
    pub entry_bin: PathBuf,
}

/// Errors emitted by the 3-OS isolated-process sandbox matrix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IsolatedProcError {
    /// `third_party_isolated_proc` is strictly Linux-only (`ERR_SANDBOX_OS_UNSUPPORTED`).
    OsUnsupported {
        /// Rejected OS.
        os: TargetOs,
        /// Canonical error code.
        code: &'static str,
    },
    /// Invalid package path, entry path, or PGID.
    InvalidSpec(String),
    /// Generated `bwrap` argv failed hardening verification.
    HardeningAuditFailed(String),
    /// `SIGKILL` delivery failed.
    SignalFailed {
        /// Process group ID.
        pgid: i32,
        /// OS error detail.
        detail: String,
    },
}
impl fmt::Display for IsolatedProcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OsUnsupported { os, code } => write!(f, "{code}: unsupported on {os:?}"),
            Self::InvalidSpec(s) => write!(f, "invalid spec: {s}"),
            Self::HardeningAuditFailed(s) => write!(f, "hardening failed: {s}"),
            Self::SignalFailed { pgid, detail } => write!(f, "SIGKILL pgid {pgid}: {detail}"),
        }
    }
}
impl std::error::Error for IsolatedProcError {}

/// Planned Barrier-3 kill action for an isolated-process worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginProcessKillAction {
    /// Active; keep running.
    KeepRunning,
    /// Graceful drain (`<= 15 ms`).
    DrainGracefully,
    /// Immediate `SIGKILL` to process group.
    SigKillGroup {
        /// Positive POSIX PGID (`> 1`).
        pgid: i32,
    },
}

/// Builds and audits Linux `bwrap` argv; fails closed on Windows/macOS (`ERR_SANDBOX_OS_UNSUPPORTED`).
pub fn build_isolated_proc_bwrap_argv(
    os: TargetOs,
    spec: &IsolatedProcSpec,
) -> Result<Vec<OsString>, IsolatedProcError> {
    if os != TargetOs::Linux {
        return Err(IsolatedProcError::OsUnsupported {
            os,
            code: ERR_SANDBOX_OS_UNSUPPORTED,
        });
    }
    check_abs(&spec.pkg_ro_dir, "pkg_ro_dir")?;
    check_abs(&spec.entry_bin, "entry_bin")?;
    if !spec.entry_bin.starts_with("/app") {
        return Err(IsolatedProcError::InvalidSpec(
            "entry_bin must reside under /app".into(),
        ));
    }
    let mut argv: Vec<OsString> = BWRAP_MANDATORY_ARGS.iter().map(OsString::from).collect();
    argv.extend([
        OsString::from("--ro-bind"),
        spec.pkg_ro_dir.as_os_str().to_os_string(),
        OsString::from("/app"),
        OsString::from("--"),
        spec.entry_bin.as_os_str().to_os_string(),
    ]);
    assert_bwrap_argv_hardened(&argv).map_err(IsolatedProcError::HardeningAuditFailed)?;
    Ok(argv)
}

/// Pure Barrier-3 dispatch mapping `(pgid, runtime_flag)` to [`PluginProcessKillAction`].
pub fn plan_kill_action(pgid: i32, flag: u8) -> Result<PluginProcessKillAction, IsolatedProcError> {
    match flag {
        FLAG_HARD_REVOKED if pgid <= 1 => Err(IsolatedProcError::InvalidSpec(format!(
            "unsafe pgid {pgid}"
        ))),
        FLAG_HARD_REVOKED => Ok(PluginProcessKillAction::SigKillGroup { pgid }),
        FLAG_DRAINING => Ok(PluginProcessKillAction::DrainGracefully),
        _ => Ok(PluginProcessKillAction::KeepRunning),
    }
}

/// Executes Barrier-3 `SIGKILL` on Linux when `flag == FLAG_HARD_REVOKED`.
pub fn kill_isolated_proc_group(
    pgid: i32,
    flag: u8,
) -> Result<PluginProcessKillAction, IsolatedProcError> {
    let action = plan_kill_action(pgid, flag)?;
    #[cfg(target_os = "linux")]
    if let PluginProcessKillAction::SigKillGroup { pgid } = action {
        use nix::sys::signal::{Signal, killpg};
        use nix::unistd::Pid;
        killpg(Pid::from_raw(pgid), Signal::SIGKILL).map_err(|e| {
            IsolatedProcError::SignalFailed {
                pgid,
                detail: e.to_string(),
            }
        })?;
    }
    Ok(action)
}

fn check_abs(p: &Path, name: &str) -> Result<(), IsolatedProcError> {
    if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(IsolatedProcError::InvalidSpec(format!(
            "`{name}` invalid: {}",
            p.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_3os_matrix_bwrap_tmpfs_run_and_fail_closed() -> Result<(), Box<dyn std::error::Error>>
    {
        let spec = IsolatedProcSpec {
            module_id: "ext.proc".into(),
            pkg_ro_dir: PathBuf::from("/var/lib/aifina/reghub/pkg_01"),
            entry_bin: PathBuf::from("/app/bin/worker"),
        };
        let argv = build_isolated_proc_bwrap_argv(TargetOs::Linux, &spec)?;
        assert_bwrap_argv_hardened(&argv)?;
        let s: Vec<_> = argv
            .iter()
            .map(|v| v.to_string_lossy().into_owned())
            .collect();
        assert!(
            s.windows(2).any(|w| w == ["--tmpfs", "/run"])
                && s.windows(2).any(|w| w == ["--cap-drop", "ALL"])
        );
        assert!(
            s.windows(3)
                .any(|w| w == ["--ro-bind", "/var/lib/aifina/reghub/pkg_01", "/app"])
        );
        for os in [TargetOs::Windows, TargetOs::MacOs] {
            let err = build_isolated_proc_bwrap_argv(os, &spec)
                .err()
                .ok_or("expected fail-closed")?;
            assert_eq!(
                err,
                IsolatedProcError::OsUnsupported {
                    os,
                    code: ERR_SANDBOX_OS_UNSUPPORTED
                }
            );
        }
        assert_eq!(
            plan_kill_action(4242, FLAG_HARD_REVOKED)?,
            PluginProcessKillAction::SigKillGroup { pgid: 4242 }
        );
        assert_eq!(
            plan_kill_action(4242, FLAG_DRAINING)?,
            PluginProcessKillAction::DrainGracefully
        );
        Ok(())
    }
}
