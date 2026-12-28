//! Unified cross-platform `OsSandboxRunner` abstraction over:
//! - Linux: `bwrap` (`--unshare-all`, `--unshare-net`, `--cap-drop ALL`) + Landlock read-only FS
//!   policy contract + Stage-2 `seccompiler` allowlist + cgroup v2 leaf
//! - macOS: Seatbelt `(deny default)` profile (`profiles/macos_parser.sb`)
//! - Windows: `AppContainer (0 Capabilities)` + `JobObject` + Windows Filtering Platform (WFP)
//!   outbound network block contract.

use std::ffi::OsString;
use std::path::PathBuf;

use aifina_core::ProblemDetails;
use aifina_ports::SandboxQuota;

use crate::SandboxedParserHost;
use crate::bwrap_runner::{BWRAP_MANDATORY_ARGS, SandboxRunOutcome, assert_bwrap_argv_hardened};
use crate::ipc::WorkerRequest;
use crate::seatbelt_runner::{MACOS_SEATBELT_PROFILE, assert_seatbelt_profile_hardened};
use crate::win_appcontainer_runner::{WindowsSandboxContract, windows_contract_for_quota};

/// Active OS kernel isolation backend enforced by [`OsSandboxRunner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OsSandboxBackend {
    /// Linux `bwrap` + Landlock filesystem confinement + Stage-2 `seccomp-bpf`.
    LinuxBwrapLandlockSeccomp,
    /// macOS Seatbelt `(deny default)` sandbox profile.
    MacOsSeatbelt,
    /// Windows `JobObject` + `AppContainer` + WFP outbound-network block.
    WindowsJobObjectWfp,
    /// Unsupported host OS (fail-closed).
    Unsupported,
}

impl OsSandboxBackend {
    /// Detects the active host OS isolation backend at compile time.
    #[must_use]
    pub const fn host_default() -> Self {
        #[cfg(target_os = "linux")]
        {
            Self::LinuxBwrapLandlockSeccomp
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOsSeatbelt
        }
        #[cfg(windows)]
        {
            Self::WindowsJobObjectWfp
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            Self::Unsupported
        }
    }
}

/// Declarative per-invocation isolation contract checked before spawning a worker process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsSandboxPolicy {
    /// Target OS isolation backend.
    pub backend: OsSandboxBackend,
    /// Require Linux Landlock read-only confinement metadata when running on Linux.
    pub require_landlock_ro: bool,
    /// Require Stage-2 `seccomp-bpf` syscall allowlist on Linux.
    pub require_seccomp_bpf: bool,
    /// Require Windows Filtering Platform (WFP) outbound network block on Windows.
    pub require_wfp_egress_block: bool,
    /// Optional read-only paths exposed inside the sandbox (e.g. XSD schemas).
    pub read_only_paths: Vec<PathBuf>,
    /// Hard memory/CPU/size quota applied to the isolated worker.
    pub quota: SandboxQuota,
}

impl Default for OsSandboxPolicy {
    fn default() -> Self {
        Self {
            backend: OsSandboxBackend::host_default(),
            require_landlock_ro: true,
            require_seccomp_bpf: true,
            require_wfp_egress_block: true,
            read_only_paths: Vec::new(),
            quota: SandboxQuota::default_spreadsheet(),
        }
    }
}

/// Cross-platform OS process isolation runner (`bwrap`+Landlock+seccomp / Seatbelt / JobObject+WFP).
pub trait OsSandboxRunner: Send + Sync {
    /// Returns the OS isolation backend enforced by this runner.
    fn backend(&self) -> OsSandboxBackend;

    /// Verifies static OS hardening invariants before launching an isolated worker process.
    fn verify_policy(&self, policy: &OsSandboxPolicy) -> Result<(), ProblemDetails>;

    /// Executes `request` + binary `body` in a fresh, single-use isolated OS worker process.
    fn run_isolated(
        &self,
        policy: &OsSandboxPolicy,
        request: &WorkerRequest,
        body: &[u8],
    ) -> Result<SandboxRunOutcome, ProblemDetails>;
}

/// Verifies static OS sandbox hardening flags for the specified backend.
pub fn verify_os_sandbox_policy(policy: &OsSandboxPolicy) -> Result<(), ProblemDetails> {
    let denied = |detail: String| {
        ProblemDetails::from_code("aifina.parser.sandbox_policy_rejected", detail).with_status(403)
    };
    for p in &policy.read_only_paths {
        let s = p.to_string_lossy();
        if s.contains("..") || s.contains('\0') {
            return Err(denied(format!(
                "invalid sandbox read-only path `{s}` contains traversal or NUL"
            )));
        }
    }
    match policy.backend {
        OsSandboxBackend::LinuxBwrapLandlockSeccomp => {
            if !policy.require_seccomp_bpf || !policy.require_landlock_ro {
                return Err(denied(
                    "Linux sandbox policy must enforce both Landlock read-only confinement and seccomp-bpf".into(),
                ));
            }
            let argv: Vec<OsString> = BWRAP_MANDATORY_ARGS
                .iter()
                .map(OsString::from)
                .chain(["--seccomp", "3"].map(OsString::from))
                .collect();
            assert_bwrap_argv_hardened(&argv).map_err(denied)?;
            Ok(())
        }
        OsSandboxBackend::MacOsSeatbelt => {
            assert_seatbelt_profile_hardened(MACOS_SEATBELT_PROFILE).map_err(denied)?;
            Ok(())
        }
        OsSandboxBackend::WindowsJobObjectWfp => {
            if !policy.require_wfp_egress_block {
                return Err(denied(
                    "Windows sandbox policy must enforce WFP outbound network block".into(),
                ));
            }
            let contract: WindowsSandboxContract = windows_contract_for_quota(&policy.quota);
            if contract.proc_thread_attribute_count != 4
                || contract.active_process_limit != 1
                || contract.child_process_policy
                    != crate::win_appcontainer_runner::PROCESS_CREATION_CHILD_PROCESS_RESTRICTED
            {
                return Err(denied(
                    "Windows AppContainer/JobObject contract violated zero-capability or single-process cap".into(),
                ));
            }
            Ok(())
        }
        OsSandboxBackend::Unsupported => Err(denied(
            "host OS has no verified kernel sandbox backend".into(),
        )),
    }
}

impl OsSandboxRunner for SandboxedParserHost {
    fn backend(&self) -> OsSandboxBackend {
        OsSandboxBackend::host_default()
    }

    fn verify_policy(&self, policy: &OsSandboxPolicy) -> Result<(), ProblemDetails> {
        verify_os_sandbox_policy(policy)
    }

    fn run_isolated(
        &self,
        policy: &OsSandboxPolicy,
        request: &WorkerRequest,
        body: &[u8],
    ) -> Result<SandboxRunOutcome, ProblemDetails> {
        self.verify_policy(policy)?;
        self.execute_raw(&policy.quota, request, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_sandbox_policy_verifies_all_three_platform_contracts() {
        for backend in [
            OsSandboxBackend::LinuxBwrapLandlockSeccomp,
            OsSandboxBackend::MacOsSeatbelt,
            OsSandboxBackend::WindowsJobObjectWfp,
        ] {
            let policy = OsSandboxPolicy {
                backend,
                ..OsSandboxPolicy::default()
            };
            assert!(verify_os_sandbox_policy(&policy).is_ok(), "{backend:?}");
        }

        let weakened_linux = OsSandboxPolicy {
            backend: OsSandboxBackend::LinuxBwrapLandlockSeccomp,
            require_landlock_ro: false,
            ..OsSandboxPolicy::default()
        };
        assert!(verify_os_sandbox_policy(&weakened_linux).is_err());

        let weakened_win = OsSandboxPolicy {
            backend: OsSandboxBackend::WindowsJobObjectWfp,
            require_wfp_egress_block: false,
            ..OsSandboxPolicy::default()
        };
        assert!(verify_os_sandbox_policy(&weakened_win).is_err());

        let traversal = OsSandboxPolicy {
            backend: OsSandboxBackend::LinuxBwrapLandlockSeccomp,
            read_only_paths: vec![PathBuf::from("/schemas/../etc/passwd")],
            ..OsSandboxPolicy::default()
        };
        assert!(verify_os_sandbox_policy(&traversal).is_err());
    }
}
