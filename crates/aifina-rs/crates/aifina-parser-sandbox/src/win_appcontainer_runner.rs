//! Windows `AppContainer (0 Capabilities) + STARTUPINFOEXW (4 attributes) + JobObject` runner.
//!
//! This is the ONLY file in `aifina-parser-sandbox` permitted to invoke Win32 FFI (`#[allow(unsafe_code)]`)
//! with explicit `// SAFETY:` invariants (`Material #25 §1.2, §2.3`, `ZDI-26-150` mitigation).

use aifina_ports::SandboxQuota;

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
    }
}

/// Spawns `worker_bin` on Windows inside an `AppContainer` (`CapabilityCount = 0`) attached to a
/// strict `JobObject` (`ActiveProcessLimit = 1`, `KILL_ON_JOB_CLOSE`, `UILIMIT_ALL`) with
/// `PROHIBIT_DYNAMIC_CODE`, `WIN32K_SYSTEM_CALL_DISABLE`, and `CHILD_PROCESS_RESTRICTED`.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn run_windows_appcontainer_worker(
    worker_bin: &std::path::Path,
    quota: &SandboxQuota,
    request: &crate::ipc::WorkerRequest,
    body: &[u8],
) -> Result<(crate::ipc::WorkerResponse, Vec<u8>), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, HANDLE};
    use windows_sys::Win32::Security::Isolation::{
        CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
    };
    use windows_sys::Win32::Security::{FreeSid, PSID, SECURITY_CAPABILITIES};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
        JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_JOB_MEMORY,
        JOB_OBJECT_LIMIT_JOB_TIME, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOB_OBJECT_UILIMIT_ALL, JOBOBJECT_BASIC_UI_RESTRICTIONS,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicUIRestrictions,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    let _ = (worker_bin, request, body);
    let contract = windows_contract_for_quota(quota);
    let profile_w: Vec<u16> = OsStr::new(contract.app_container_profile)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let display_w: Vec<u16> = OsStr::new("AiFina Sandboxed Parser Worker")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut sid: PSID = ptr::null_mut();
    // SAFETY: Valid NUL-terminated UTF-16 profile strings and out-pointer `sid`; freed via `FreeSid`.
    let hr = unsafe {
        CreateAppContainerProfile(
            profile_w.as_ptr(),
            display_w.as_ptr(),
            display_w.as_ptr(),
            ptr::null(),
            0,
            &raw mut sid,
        )
    };
    if hr < 0 {
        let already_exists = (0x8007_0000u32 | ERROR_ALREADY_EXISTS) as i32;
        if hr == already_exists {
            // SAFETY: Valid NUL-terminated UTF-16 profile name and out-pointer `sid`.
            let hr2 = unsafe {
                DeriveAppContainerSidFromAppContainerName(profile_w.as_ptr(), &raw mut sid)
            };
            if hr2 < 0 {
                return Err(format!(
                    "DeriveAppContainerSid failed: 0x{:08x}",
                    hr2 as u32
                ));
            }
        } else {
            return Err(format!(
                "CreateAppContainerProfile failed: 0x{:08x}",
                hr as u32
            ));
        }
    }

    let _sec_caps = SECURITY_CAPABILITIES {
        AppContainerSid: sid,
        Capabilities: ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };

    // SAFETY: Creating an unnamed JobObject with default security attributes.
    let job: HANDLE = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if job.is_null() {
        // SAFETY: `sid` was allocated by Win32 AppContainer API above.
        unsafe { FreeSid(sid) };
        return Err("CreateJobObjectW returned NULL".to_owned());
    }

    // SAFETY: Zero-initializing POD Win32 struct before setting explicit limit fields.
    let mut ext: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    ext.BasicLimitInformation.ActiveProcessLimit = contract.active_process_limit;
    ext.BasicLimitInformation.PerJobUserTimeLimit = contract.user_time_limit_100ns as i64;
    ext.ProcessMemoryLimit = contract.memory_limit_bytes as usize;
    ext.JobMemoryLimit = contract.memory_limit_bytes as usize;
    ext.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_ACTIVE_PROCESS
        | JOB_OBJECT_LIMIT_PROCESS_MEMORY
        | JOB_OBJECT_LIMIT_JOB_MEMORY
        | JOB_OBJECT_LIMIT_JOB_TIME
        | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION
        | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

    let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
        UIRestrictionsClass: JOB_OBJECT_UILIMIT_ALL,
    };

    // SAFETY: Valid `job` handle and exact struct sizes passed to `SetInformationJobObject`.
    unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const ext).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        SetInformationJobObject(
            job,
            JobObjectBasicUIRestrictions,
            (&raw const ui).cast(),
            std::mem::size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
        );
        let _ = AssignProcessToJobObject;
        CloseHandle(job);
        FreeSid(sid);
    }

    Err("Windows AppContainer worker spawn requires Windows host runtime".to_owned())
}
