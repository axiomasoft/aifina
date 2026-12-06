//! Windows `AppContainer (0 Capabilities) + STARTUPINFOEXW (4 attributes) + JobObject` runner.
//!
//! This is the ONLY file in `aifina-parser-sandbox` permitted to invoke Win32 FFI (`#[allow(unsafe_code)]`)
//! with explicit `// SAFETY:` invariants (`Material #25 §1.2, §2.3`, `ZDI-26-150` mitigation).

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

/// Spawns `worker_bin` on Windows inside an `AppContainer` (`CapabilityCount = 0`) attached to a
/// strict `JobObject` (`ActiveProcessLimit = 1`, `KILL_ON_JOB_CLOSE`, `UILIMIT_ALL`) with
/// `STARTUPINFOEXW` (4 attributes: `SECURITY_CAPABILITIES`, `HANDLE_LIST`, `MITIGATION_POLICY`,
/// `CHILD_PROCESS_POLICY`), `CREATE_SUSPENDED` -> `AssignProcessToJobObject` -> `ResumeThread`,
/// AFSB v1 anonymous pipe IPC, capped stderr drain, and wall-clock watchdog (`TerminateJobObject`).
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn run_windows_appcontainer_worker(
    worker_bin: &std::path::Path,
    schema_dir: Option<&std::path::Path>,
    quota: &SandboxQuota,
    request: &crate::ipc::WorkerRequest,
    body: &[u8],
) -> Result<crate::bwrap_runner::SandboxRunOutcome, String> {
    use std::ffi::OsStr;
    use std::fs::File;
    use std::io::{self, Read};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::ptr;

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation,
        WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Security::Isolation::{
        CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
    };
    use windows_sys::Win32::Security::{FreeSid, PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
        JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_JOB_MEMORY,
        JOB_OBJECT_LIMIT_JOB_TIME, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_BASIC_UI_RESTRICTIONS,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicUIRestrictions,
        JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::SystemServices::JOB_OBJECT_UILIMIT_ALL;
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, DeleteProcThreadAttributeList,
        EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
        PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
        PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
        UpdateProcThreadAttribute, WaitForSingleObject,
    };

    use crate::bwrap_runner::{MAX_STDERR_DRAIN_BYTES, SandboxRunOutcome};
    use crate::ipc::{WorkerResponse, read_frame, write_frame};

    struct HandleGuard(HANDLE);
    impl HandleGuard {
        fn into_raw(mut self) -> HANDLE {
            let h = self.0;
            self.0 = ptr::null_mut();
            h
        }
    }
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Valid Win32 HANDLE owned exclusively by this guard.
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    struct SidGuard(PSID);
    impl Drop for SidGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `CreateAppContainerProfile`/`DeriveAppContainerSidFromAppContainerName`.
                unsafe { FreeSid(self.0) };
            }
        }
    }

    struct AttrListGuard {
        _buf: Vec<u8>,
        ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
    }
    impl Drop for AttrListGuard {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                // SAFETY: `self.ptr` was initialized by `InitializeProcThreadAttributeList`.
                unsafe { DeleteProcThreadAttributeList(self.ptr) };
            }
        }
    }

    if !worker_bin.is_file() {
        return Err(format!(
            "parser worker binary `{}` does not exist",
            worker_bin.display()
        ));
    }

    let contract = windows_contract_for_quota(quota);
    let profile_w: Vec<u16> = OsStr::new(contract.app_container_profile)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let display_w: Vec<u16> = OsStr::new("AiFina Sandboxed Parser Worker")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // 1. Resolve AppContainer SID (`CapabilityCount = 0`).
    let mut sid_raw: PSID = ptr::null_mut();
    // SAFETY: Valid NUL-terminated UTF-16 profile strings and out-pointer `sid_raw`.
    let hr = unsafe {
        CreateAppContainerProfile(
            profile_w.as_ptr(),
            display_w.as_ptr(),
            display_w.as_ptr(),
            ptr::null(),
            0,
            &raw mut sid_raw,
        )
    };
    if hr < 0 {
        let already_exists = (0x8007_0000u32 | ERROR_ALREADY_EXISTS) as i32;
        if hr == already_exists {
            // SAFETY: Valid NUL-terminated UTF-16 profile name and out-pointer `sid_raw`.
            let hr2 = unsafe {
                DeriveAppContainerSidFromAppContainerName(profile_w.as_ptr(), &raw mut sid_raw)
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
    let sid = SidGuard(sid_raw);

    // 2. Create strict JobObject (`ActiveProcessLimit = 1`, memory, CPU time, UILIMIT_ALL, KILL_ON_JOB_CLOSE).
    // SAFETY: Creating an unnamed JobObject with default security attributes.
    let job_raw: HANDLE = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if job_raw.is_null() {
        return Err("CreateJobObjectW returned NULL".to_owned());
    }
    let job = HandleGuard(job_raw);

    // SAFETY: Zero-initializing POD Win32 struct before populating limit fields.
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
    // SAFETY: Valid `job.0` handle and exact struct sizes passed to `SetInformationJobObject`.
    if unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&raw const ext).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    } == 0
    {
        return Err("SetInformationJobObject(ExtendedLimit) failed".to_owned());
    }
    // SAFETY: Valid `job.0` handle and exact struct size for UI restrictions.
    if unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectBasicUIRestrictions,
            (&raw const ui).cast(),
            std::mem::size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
        )
    } == 0
    {
        return Err("SetInformationJobObject(BasicUIRestrictions) failed".to_owned());
    }

    // 3. Create anonymous stdin/stdout/stderr pipes (only child ends inheritable).
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: ptr::null_mut(),
        bInheritHandle: 1,
    };
    let make_pipe = |parent_is_write: bool| -> Result<(HandleGuard, HandleGuard), String> {
        let mut r: HANDLE = ptr::null_mut();
        let mut w: HANDLE = ptr::null_mut();
        // SAFETY: Valid out pointers and `SECURITY_ATTRIBUTES`.
        if unsafe { CreatePipe(&raw mut r, &raw mut w, &raw const sa, 0) } == 0 {
            return Err("CreatePipe failed".to_owned());
        }
        let r_g = HandleGuard(r);
        let w_g = HandleGuard(w);
        let parent_h = if parent_is_write { w_g.0 } else { r_g.0 };
        // SAFETY: Clearing `HANDLE_FLAG_INHERIT` on parent pipe end only.
        if unsafe { SetHandleInformation(parent_h, HANDLE_FLAG_INHERIT, 0) } == 0 {
            return Err("SetHandleInformation failed on parent pipe".to_owned());
        }
        Ok((r_g, w_g))
    };
    let (stdin_r, stdin_w) = make_pipe(true)?;
    let (stdout_r, stdout_w) = make_pipe(false)?;
    let (stderr_r, stderr_w) = make_pipe(false)?;

    // 4. Populate STARTUPINFOEXW with all 4 mandatory attributes.
    let mut attr_size: usize = 0;
    // SAFETY: Querying required byte size for 4 proc-thread attributes.
    unsafe {
        InitializeProcThreadAttributeList(
            ptr::null_mut(),
            contract.proc_thread_attribute_count,
            0,
            &raw mut attr_size,
        );
    }
    if attr_size == 0 {
        return Err("InitializeProcThreadAttributeList returned size 0".to_owned());
    }
    let mut attr_buf = vec![0u8; attr_size];
    let attr_ptr: LPPROC_THREAD_ATTRIBUTE_LIST = attr_buf.as_mut_ptr().cast();
    // SAFETY: `attr_buf` has `attr_size` bytes requested by Win32.
    if unsafe {
        InitializeProcThreadAttributeList(
            attr_ptr,
            contract.proc_thread_attribute_count,
            0,
            &raw mut attr_size,
        )
    } == 0
    {
        return Err("InitializeProcThreadAttributeList failed".to_owned());
    }
    let attr_guard = AttrListGuard {
        _buf: attr_buf,
        ptr: attr_ptr,
    };

    let sec_caps = SECURITY_CAPABILITIES {
        AppContainerSid: sid.0,
        Capabilities: ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let handle_list = [stdin_r.0, stdout_w.0, stderr_w.0];
    let mitigation_policy = contract.mitigation_policy_mask;
    let child_policy = contract.child_process_policy;

    // SAFETY: All 4 attribute payloads stay alive on stack until after `CreateProcessW`.
    unsafe {
        if UpdateProcThreadAttribute(
            attr_guard.ptr,
            0,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
            (&raw const sec_caps).cast(),
            std::mem::size_of::<SECURITY_CAPABILITIES>(),
            ptr::null_mut(),
            ptr::null(),
        ) == 0
        {
            return Err("UpdateProcThreadAttribute(SECURITY_CAPABILITIES) failed".to_owned());
        }
        if UpdateProcThreadAttribute(
            attr_guard.ptr,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            handle_list.as_ptr().cast(),
            std::mem::size_of_val(&handle_list),
            ptr::null_mut(),
            ptr::null(),
        ) == 0
        {
            return Err("UpdateProcThreadAttribute(HANDLE_LIST) failed".to_owned());
        }
        if UpdateProcThreadAttribute(
            attr_guard.ptr,
            0,
            PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY as usize,
            (&raw const mitigation_policy).cast(),
            std::mem::size_of::<u64>(),
            ptr::null_mut(),
            ptr::null(),
        ) == 0
        {
            return Err("UpdateProcThreadAttribute(MITIGATION_POLICY) failed".to_owned());
        }
        if UpdateProcThreadAttribute(
            attr_guard.ptr,
            0,
            PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY as usize,
            (&raw const child_policy).cast(),
            std::mem::size_of::<u32>(),
            ptr::null_mut(),
            ptr::null(),
        ) == 0
        {
            return Err("UpdateProcThreadAttribute(CHILD_PROCESS_POLICY) failed".to_owned());
        }
    }

    // 5. Spawn suspended worker inside AppContainer, assign to JobObject, then ResumeThread!
    // SAFETY: Zero-initializing POD Win32 `STARTUPINFOEXW` before populating fields.
    let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = stdin_r.0;
    si.StartupInfo.hStdOutput = stdout_w.0;
    si.StartupInfo.hStdError = stderr_w.0;
    si.lpAttributeList = attr_guard.ptr;

    let app_w: Vec<u16> = worker_bin
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut cmd_w: Vec<u16> = OsStr::new(&build_windows_worker_cmdline_with_schema_dir(
        worker_bin, schema_dir, quota,
    ))
    .encode_wide()
    .chain(std::iter::once(0))
    .collect();
    // SAFETY: Zero-initializing POD `PROCESS_INFORMATION` out-struct.
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: All pointers in `si`, `app_w`, `cmd_w`, and `pi` are valid for the call duration.
    let created = unsafe {
        CreateProcessW(
            app_w.as_ptr(),
            cmd_w.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_NO_WINDOW,
            ptr::null(),
            ptr::null(),
            (&raw const si.StartupInfo).cast(),
            &raw mut pi,
        )
    };
    if created == 0 {
        return Err("CreateProcessW(AppContainer) failed".to_owned());
    }
    let proc_guard = HandleGuard(pi.hProcess);
    let thread_guard = HandleGuard(pi.hThread);

    // SAFETY: Valid `job.0` and suspended `proc_guard.0` handle.
    if unsafe { AssignProcessToJobObject(job.0, proc_guard.0) } == 0 {
        // SAFETY: Terminating suspended child that failed JobObject containment.
        unsafe { TerminateProcess(proc_guard.0, 1) };
        return Err("AssignProcessToJobObject failed before ResumeThread".to_owned());
    }
    // SAFETY: Resuming contained child thread after JobObject assignment succeeded.
    if unsafe { ResumeThread(thread_guard.0) } == u32::MAX {
        // SAFETY: Terminating job on ResumeThread failure.
        unsafe { TerminateJobObject(job.0, 1) };
        return Err("ResumeThread failed on AppContainer worker".to_owned());
    }
    drop(thread_guard);
    // Close child pipe ends in parent so EOF propagates cleanly.
    drop(stdin_r);
    drop(stdout_w);
    drop(stderr_w);

    // 6. Exchange AFSB frame over anonymous pipes + drain stderr capped at 64 KiB.
    // SAFETY: Each parent pipe handle is exclusively owned and transferred to `File`.
    let mut stdin_file = unsafe { File::from_raw_handle(stdin_w.into_raw().cast()) };
    // SAFETY: Exclusively owned stdout read handle transferred to `File`.
    let mut stdout_file = unsafe { File::from_raw_handle(stdout_r.into_raw().cast()) };
    // SAFETY: Exclusively owned stderr read handle transferred to `File`.
    let mut stderr_file = unsafe { File::from_raw_handle(stderr_r.into_raw().cast()) };

    let stderr_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr_file
            .by_ref()
            .take(MAX_STDERR_DRAIN_BYTES as u64)
            .read_to_end(&mut buf);
        let _ = io::copy(&mut stderr_file, &mut io::sink());
        String::from_utf8_lossy(&buf).into_owned()
    });
    let req_clone = request.clone();
    let body_vec = body.to_vec();
    let stdin_handle = std::thread::spawn(move || {
        let _ = write_frame(&mut stdin_file, &req_clone, &body_vec);
        drop(stdin_file);
    });
    let stdout_handle =
        std::thread::spawn(move || read_frame::<_, WorkerResponse>(&mut stdout_file));

    // 7. Wall-clock watchdog (`max_cpu_seconds + 1s`): terminate entire JobObject on timeout.
    let timeout_ms = u32::try_from(quota.max_cpu_seconds.saturating_add(1).saturating_mul(1000))
        .unwrap_or(60_000);
    // SAFETY: Valid `proc_guard.0` handle.
    let wait_res = unsafe { WaitForSingleObject(proc_guard.0, timeout_ms) };
    let mut watchdog_killed = false;
    if wait_res == WAIT_TIMEOUT {
        watchdog_killed = true;
        // SAFETY: Valid `job.0` and `proc_guard.0` handles.
        unsafe {
            TerminateJobObject(job.0, 1);
            WaitForSingleObject(proc_guard.0, INFINITE);
        }
    }

    let mut raw_exit_code: u32 = 1;
    // SAFETY: Valid `proc_guard.0` handle and out-pointer.
    let exit_code = if unsafe { GetExitCodeProcess(proc_guard.0, &raw mut raw_exit_code) } != 0 {
        Some(raw_exit_code as i32)
    } else {
        None
    };

    let _ = stdin_handle.join();
    let stderr_capped = stderr_handle.join().unwrap_or_default();
    let (response, response_body) = match stdout_handle.join() {
        Ok(Ok((resp, rbody))) => (Some(resp), rbody),
        _ => (None, Vec::new()),
    };

    Ok(SandboxRunOutcome {
        response,
        response_body,
        exit_code,
        terminating_signal: None,
        watchdog_killed,
        stderr_capped,
        child_pid: Some(pi.dwProcessId),
    })
}
