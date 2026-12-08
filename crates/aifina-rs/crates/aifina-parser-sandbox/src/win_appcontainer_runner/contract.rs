use aifina_ports::SandboxQuota;

/// `winbase.h`: `PROCESS_CREATION_MITIGATION_POLICY_WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON`.
pub const PROCESS_CREATION_MITIGATION_POLICY_WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON: u64 =
    0x0000_0001_u64 << 28;
/// `winbase.h`: `PROCESS_CREATION_MITIGATION_POLICY_PROHIBIT_DYNAMIC_CODE_ALWAYS_ON`.
pub const PROCESS_CREATION_MITIGATION_POLICY_PROHIBIT_DYNAMIC_CODE_ALWAYS_ON: u64 =
    0x0000_0001_u64 << 36;
/// `winbase.h`: `PROCESS_CREATION_CHILD_PROCESS_RESTRICTED` (`DWORD` attribute value).
pub const PROCESS_CREATION_CHILD_PROCESS_RESTRICTED: u32 = 0x01;

/// Declarative summary of the 3-layer Windows parser sandbox enforcement contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsSandboxContract {
    /// AppContainer profile name (`AiFina.ParserWorker`, `CapabilityCount = 0`).
    pub app_container_profile: &'static str,
    /// Number of `STARTUPINFOEXW` attributes (`4`: security capabilities, handle list, mitigation policy, child process policy).
    pub proc_thread_attribute_count: u32,
    /// `JOBOBJECT_EXTENDED_LIMIT_INFORMATION::ActiveProcessLimit` (`1`).
    pub active_process_limit: u32,
    /// `ProcessMemoryLimit` and `JobMemoryLimit` in bytes.
    pub memory_limit_bytes: u64,
    /// `PerJobUserTimeLimit` in 100-ns ticks (`max_cpu_seconds * 10_000_000`).
    pub user_time_limit_100ns: u64,
    /// Combined `PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY` bitmask.
    pub mitigation_policy_mask: u64,
    /// `PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY` value (`PROCESS_CREATION_CHILD_PROCESS_RESTRICTED`).
    pub child_process_policy: u32,
}

/// Computes the exact Windows sandbox limits for `quota`.
#[must_use]
pub const fn windows_contract_for_quota(quota: &SandboxQuota) -> WindowsSandboxContract {
    WindowsSandboxContract {
        app_container_profile: "AiFina.ParserWorker",
        proc_thread_attribute_count: 4,
        active_process_limit: 1,
        memory_limit_bytes: quota.max_memory_bytes,
        user_time_limit_100ns: quota.max_cpu_seconds.saturating_mul(10_000_000),
        mitigation_policy_mask: PROCESS_CREATION_MITIGATION_POLICY_PROHIBIT_DYNAMIC_CODE_ALWAYS_ON
            | PROCESS_CREATION_MITIGATION_POLICY_WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON,
        child_process_policy: PROCESS_CREATION_CHILD_PROCESS_RESTRICTED,
    }
}

/// Builds a quoted Windows command line for `aifina-parser-worker.exe` carrying resource quotas.
#[must_use]
pub fn build_windows_worker_cmdline(worker_bin: &std::path::Path, quota: &SandboxQuota) -> String {
    build_windows_worker_cmdline_with_schema_dir(worker_bin, None, quota)
}

/// Builds a quoted Windows command line for `aifina-parser-worker.exe` carrying resource quotas
/// and an optional configured XSD schema directory (`--schema-dir`).
#[must_use]
pub fn build_windows_worker_cmdline_with_schema_dir(
    worker_bin: &std::path::Path,
    schema_dir: Option<&std::path::Path>,
    quota: &SandboxQuota,
) -> String {
    let nofile = if quota.max_cpu_seconds > 10 { 32 } else { 16 };
    let mut cmd = format!(
        "\"{}\" --rlimit-as-bytes {} --rlimit-cpu-secs {} --rlimit-nofile {}",
        worker_bin.display(),
        quota.max_memory_bytes,
        quota.max_cpu_seconds,
        nofile
    );
    if let Some(dir) = schema_dir {
        let dir_s = dir.display().to_string();
        let trimmed = dir_s.trim_end_matches('\\');
        cmd.push_str(&format!(" --schema-dir \"{trimmed}\""));
    }
    cmd
}
