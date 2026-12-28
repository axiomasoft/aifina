//! Linux `bwrap` + 2-stage `seccomp-bpf` + `--info-fd`/`--block-fd` cgroup v2 leaf runner
//! (100% safe Rust — ZERO `unsafe`, ZERO `pre_exec`).

mod binary;
#[cfg(target_os = "linux")]
use binary::resolve_bwrap_binary;
pub use binary::resolve_parser_worker_binary;
#[cfg(target_os = "linux")]
mod cgroup;
#[cfg(target_os = "linux")]
pub use cgroup::LeafCgroupGuard;
#[cfg(target_os = "linux")]
pub use cgroup::attach_leaf_cgroup_in_base;
#[cfg(target_os = "linux")]
pub use cgroup::resolve_cgroup_leaf_base;

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
static SPAWN_FD_LOCK: Mutex<()> = Mutex::new(());
#[cfg(target_os = "linux")]
static CGROUP_LEAF_SEQ: AtomicU64 = AtomicU64::new(1);

use aifina_ports::SandboxQuota;

use crate::ipc::{WorkerRequest, WorkerResponse, read_frame, write_frame};

/// Mandatory `bwrap` hardening arguments (`ADR-002`, `Material #25 §2.3`).
pub const BWRAP_MANDATORY_ARGS: &[&str] = &[
    "--die-with-parent",
    "--new-session",
    "--clearenv",
    "--unshare-all",
    "--unshare-user",
    "--disable-userns",
    "--unshare-net",
    "--unshare-pid",
    "--unshare-ipc",
    "--unshare-uts",
    "--as-pid-1",
    "--cap-drop",
    "ALL",
    "--tmpfs",
    "/tmp",
    "--tmpfs",
    "/run",
    "--chdir",
    "/",
];

/// Maximum `stderr` bytes drained from the worker to avoid pipe-buffer deadlock (`64 KiB`).
pub const MAX_STDERR_DRAIN_BYTES: usize = 64 * 1024;

/// Raw execution outcome from a single isolated `1 doc = 1 fresh worker` run.
#[derive(Debug, Clone)]
pub struct SandboxRunOutcome {
    /// Decoded `AFSB` response header when the worker completed cleanly.
    pub response: Option<WorkerResponse>,
    /// Optional raw response body bytes.
    pub response_body: Vec<u8>,
    /// Process exit code (`None` if killed by signal).
    pub exit_code: Option<i32>,
    /// Signal number that terminated the worker on Unix (e.g. `SIGSYS = 31`, `SIGKILL = 9`).
    pub terminating_signal: Option<i32>,
    /// Whether the host watchdog fired `SIGKILL`.
    pub watchdog_killed: bool,
    /// Captured `stderr` truncated to `64 KiB`.
    pub stderr_capped: String,
    /// Child PID reported by `bwrap --info-fd`.
    pub child_pid: Option<u32>,
}

/// Verifies that a `bwrap` argv enforces every mandatory security flag (`--unshare-net`,
/// `--tmpfs /run`, `--as-pid-1`, `--disable-userns`, `--cap-drop ALL`, etc.).
pub fn assert_bwrap_argv_hardened(argv: &[OsString]) -> Result<(), String> {
    let strs: Vec<String> = argv
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    for flag in [
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--unshare-all",
        "--unshare-user",
        "--disable-userns",
        "--unshare-net",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--as-pid-1",
    ] {
        if !strs.iter().any(|s| s == flag) {
            return Err(format!("missing mandatory bwrap flag `{flag}`"));
        }
    }
    if !strs
        .windows(2)
        .any(|w| w[0] == "--cap-drop" && w[1] == "ALL")
    {
        return Err("missing mandatory `--cap-drop ALL`".to_owned());
    }
    if !strs.windows(2).any(|w| w[0] == "--tmpfs" && w[1] == "/tmp") {
        return Err("missing mandatory `--tmpfs /tmp`".to_owned());
    }
    if !strs.windows(2).any(|w| w[0] == "--tmpfs" && w[1] == "/run") {
        return Err("missing mandatory `--tmpfs /run`".to_owned());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn set_cloexec(fd: &std::os::fd::OwnedFd) -> Result<(), String> {
    use nix::fcntl::{FcntlArg, FdFlag, fcntl};
    fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))
        .map(|_| ())
        .map_err(|e| format!("fcntl(F_SETFD, FD_CLOEXEC) failed: {e}"))
}

#[cfg(target_os = "linux")]
fn parse_child_pid_from_info_json(raw: &[u8]) -> Option<u32> {
    let val: serde_json::Value = serde_json::from_slice(raw).ok()?;
    val.get("child-pid")
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
}

/// Runs a single isolated `aifina-parser-worker` inside Linux `bwrap` with:
/// - `--as-pid-1 --info-fd <fd> --block-fd <fd>` handshake (mandatory fail-closed cgroup v2 `pids.max=1` + `memory.max` BEFORE `execve`)
/// - Stage-1 `seccomp-bpf` passed via `--seccomp <fd>` + Stage-2 `seccomp-bpf` inside worker
/// - `AFSB` v1 length-prefixed `stdin`/`stdout` framing (0 base64)
/// - Dedicated `stderr` drain thread capped at `64 KiB`
/// - Host wall-clock watchdog sending `SIGKILL` after `RLIMIT_CPU + 1s` (`0` zombies).
#[cfg(target_os = "linux")]
pub fn run_linux_bwrap_worker(
    worker_bin: &Path,
    schema_dir: Option<&Path>,
    quota: &SandboxQuota,
    request: &WorkerRequest,
    body: &[u8],
) -> Result<SandboxRunOutcome, String> {
    run_linux_bwrap_worker_with_cgroup(worker_bin, schema_dir, None, quota, request, body)
}

/// Same as [`run_linux_bwrap_worker`] with an explicit optional cgroup v2 leaf base directory.
#[cfg(target_os = "linux")]
pub fn run_linux_bwrap_worker_with_cgroup(
    worker_bin: &Path,
    schema_dir: Option<&Path>,
    cgroup_leaf_base: Option<&Path>,
    quota: &SandboxQuota,
    request: &WorkerRequest,
    body: &[u8],
) -> Result<SandboxRunOutcome, String> {
    use std::fs::File;
    use std::os::fd::AsRawFd;

    let bwrap_bin = resolve_bwrap_binary()
        .ok_or_else(|| "bwrap binary not found at /usr/bin/bwrap".to_owned())?;
    if !worker_bin.is_file() {
        return Err(format!(
            "parser worker binary `{}` does not exist",
            worker_bin.display()
        ));
    }
    // Fail-closed preflight: require writable delegated cgroup v2 BEFORE spawning worker.
    let cgroup_base = resolve_cgroup_leaf_base(cgroup_leaf_base)?;

    // 1-2. Serialize inheritable pipe creation + spawn + child-end drop under `SPAWN_FD_LOCK`
    // so concurrent threads never inherit another worker's `--info-fd`/`--block-fd`/`--seccomp` FDs.
    let stage1_bpf = crate::seccomp::build_stage1_bpf_bytes()?;
    let (info_r, block_w, mut child) = {
        let _spawn_guard = SPAWN_FD_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let (info_r, info_w) = nix::unistd::pipe().map_err(|e| format!("info pipe failed: {e}"))?;
        set_cloexec(&info_r)?;

        let (block_r, block_w) =
            nix::unistd::pipe().map_err(|e| format!("block pipe failed: {e}"))?;
        set_cloexec(&block_w)?;

        let (seccomp_r, seccomp_w) =
            nix::unistd::pipe().map_err(|e| format!("seccomp pipe failed: {e}"))?;
        set_cloexec(&seccomp_w)?;
        {
            let mut sw = File::from(seccomp_w);
            sw.write_all(&stage1_bpf)
                .map_err(|e| format!("writing stage-1 BPF to pipe failed: {e}"))?;
        }

        let mut argv: Vec<OsString> = BWRAP_MANDATORY_ARGS.iter().map(OsString::from).collect();
        argv.extend([
            OsString::from("--ro-bind"),
            worker_bin.as_os_str().to_os_string(),
            OsString::from("/bin/worker"),
            OsString::from("--ro-bind"),
            OsString::from("/usr"),
            OsString::from("/usr"),
            OsString::from("--ro-bind"),
            OsString::from("/lib"),
            OsString::from("/lib"),
            OsString::from("--ro-bind-try"),
            OsString::from("/lib64"),
            OsString::from("/lib64"),
        ]);
        if let Some(sdir) = schema_dir {
            argv.extend([
                OsString::from("--ro-bind"),
                sdir.as_os_str().to_os_string(),
                OsString::from("/schemas"),
            ]);
        }
        argv.extend([
            OsString::from("--info-fd"),
            OsString::from(info_w.as_raw_fd().to_string()),
            OsString::from("--block-fd"),
            OsString::from(block_r.as_raw_fd().to_string()),
            OsString::from("--seccomp"),
            OsString::from(seccomp_r.as_raw_fd().to_string()),
            OsString::from("--"),
            OsString::from("/bin/worker"),
            OsString::from("--schema-dir"),
            OsString::from("/schemas"),
            OsString::from("--rlimit-as-bytes"),
            OsString::from(quota.max_memory_bytes.to_string()),
            OsString::from("--rlimit-cpu-secs"),
            OsString::from(quota.max_cpu_seconds.to_string()),
            OsString::from("--rlimit-nofile"),
            OsString::from(if quota.max_cpu_seconds > 10 {
                "32"
            } else {
                "16"
            }),
        ]);

        assert_bwrap_argv_hardened(&argv)?;

        let child = Command::new(&bwrap_bin)
            .args(&argv)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to spawn bwrap: {e}"))?;

        // Drop child ends while still holding `SPAWN_FD_LOCK`.
        drop(info_w);
        drop(block_r);
        drop(seccomp_r);

        (info_r, block_w, child)
    };

    // 3. Handshake: read {"child-pid": N} from info-fd, enforce mandatory cgroup v2 leaf
    //    attachment (`pids.max=1`, `memory.max`) FAIL-CLOSED, and ONLY THEN unblock execve!
    let mut info_buf = Vec::new();
    {
        let mut ir = File::from(info_r);
        let mut chunk = [0u8; 512];
        while info_buf.len() < 4096 {
            match ir.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    info_buf.extend_from_slice(&chunk[..n]);
                    if parse_child_pid_from_info_json(&info_buf).is_some() {
                        break;
                    }
                }
            }
        }
    }
    let Some(pid) = parse_child_pid_from_info_json(&info_buf) else {
        drop(block_w);
        let _ = child.kill();
        let _ = child.wait();
        return Err(
            "bwrap --info-fd handshake yielded no child-pid; aborting worker before execve"
                .to_owned(),
        );
    };
    let _cgroup_guard = match attach_leaf_cgroup_in_base(&cgroup_base, pid, quota.max_memory_bytes)
    {
        Ok(guard) => guard,
        Err(err) => {
            drop(block_w);
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "mandatory cgroup v2 leaf containment failed before execve: {err}"
            ));
        }
    };
    let child_pid = Some(pid);
    {
        let mut bw = File::from(block_w);
        if let Err(e) = bw.write_all(&[1u8]) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "failed to unblock bwrap --block-fd after cgroup attach: {e}"
            ));
        }
    }

    exchange(child, child_pid, quota, request, body)
}

#[cfg(target_os = "linux")]
pub(crate) fn exchange(
    mut child: std::process::Child,
    child_pid: Option<u32>,
    quota: &SandboxQuota,
    request: &WorkerRequest,
    body: &[u8],
) -> Result<SandboxRunOutcome, String> {
    use std::os::unix::process::ExitStatusExt;
    // 4. Drain stderr asynchronously with 64 KiB cap (prevents pipe-buffer deadlock).
    let stderr_handle = child.stderr.take().map(|mut err_pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = err_pipe
                .by_ref()
                .take(MAX_STDERR_DRAIN_BYTES as u64)
                .read_to_end(&mut buf);
            // Discard any remaining bytes beyond cap without storing in RAM.
            let _ = io::copy(&mut err_pipe, &mut io::sink());
            String::from_utf8_lossy(&buf).into_owned()
        })
    });

    // 5. Write AFSB request frame on a writer thread and close stdin immediately.
    let stdin_pipe = child.stdin.take();
    let req_clone = request.clone();
    let body_vec = body.to_vec();
    let stdin_handle = stdin_pipe.map(|mut stdin| {
        std::thread::spawn(move || {
            let _ = write_frame(&mut stdin, &req_clone, &body_vec);
            drop(stdin);
        })
    });

    // 6. Read single AFSB response frame from stdout on a reader thread so watchdog can kill.
    let stdout_pipe = child.stdout.take();
    let stdout_handle = stdout_pipe
        .map(|mut stdout| std::thread::spawn(move || read_frame::<_, WorkerResponse>(&mut stdout)));

    // 7. Wall-clock watchdog (`RLIMIT_CPU + 1s`): wait with polling and SIGKILL on timeout.
    let watchdog_deadline =
        Instant::now() + Duration::from_secs(quota.max_cpu_seconds.saturating_add(1));
    let killed_flag = Arc::new(AtomicBool::new(false));
    let status: ExitStatus = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= watchdog_deadline {
                    killed_flag.store(true, Ordering::SeqCst);
                    let _ = child.kill();
                    match child.wait() {
                        Ok(st) => break st,
                        Err(e) => return Err(format!("wait after watchdog SIGKILL failed: {e}")),
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(format!("try_wait on bwrap child failed: {e}")),
        }
    };

    if let Some(h) = stdin_handle {
        let _ = h.join();
    }
    let stderr_capped = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let frame_res = stdout_handle.and_then(|h| h.join().ok());

    let (response, response_body) = match frame_res {
        Some(Ok((resp, rbody))) => (Some(resp), rbody),
        _ => (None, Vec::new()),
    };

    // Note: with `--as-pid-1`, when the worker inside bwrap is killed by signal S (e.g. SIGSYS=31),
    // bwrap either exits with signal S OR exit code 128 + S.
    let mut terminating_signal = status.signal();
    let exit_code = status.code();
    if terminating_signal.is_none()
        && let Some(code) = exit_code
        && code > 128
    {
        terminating_signal = Some(code - 128);
    }

    Ok(SandboxRunOutcome {
        response,
        response_body,
        exit_code,
        terminating_signal,
        watchdog_killed: killed_flag.load(Ordering::SeqCst),
        stderr_capped,
        child_pid,
    })
}
