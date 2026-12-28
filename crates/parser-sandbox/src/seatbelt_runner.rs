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
///
/// Passes `SCHEMA_DIR` both to Seatbelt (`-D SCHEMA_DIR=...`) and to `aifina-parser-worker`
/// (`--schema-dir ...`) so named XSD validation reads directly from the granted schema directory.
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
        "--schema-dir".to_owned(),
        schema_dir.display().to_string(),
    ]
}

/// Strips benign macOS `sandbox-exec` deprecation warnings from captured worker `stderr`
/// (`Material #25 §2.3`).
#[must_use]
pub fn filter_seatbelt_stderr(raw: &str) -> String {
    raw.lines()
        .filter(|line| !line.contains("WARNING: sandbox-exec is deprecated"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Executes a single isolated `aifina-parser-worker` on macOS under Seatbelt `(deny default)`
/// (`Material #25 §2.3`, `ZDI-26-451` compliant, 100% safe Rust).
#[cfg(target_os = "macos")]
pub fn run_macos_seatbelt_worker(
    worker_bin: &Path,
    schema_dir: Option<&Path>,
    quota: &aifina_ports::SandboxQuota,
    request: &crate::ipc::WorkerRequest,
    body: &[u8],
) -> Result<crate::bwrap_runner::SandboxRunOutcome, String> {
    use std::io::{self, Read};
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use crate::bwrap_runner::{MAX_STDERR_DRAIN_BYTES, SandboxRunOutcome};
    use crate::ipc::{WorkerResponse, read_frame, write_frame};

    static PROFILE_SEQ: AtomicU64 = AtomicU64::new(1);

    assert_seatbelt_profile_hardened(MACOS_SEATBELT_PROFILE)?;
    let sandbox_exec = Path::new("/usr/bin/sandbox-exec");
    if !sandbox_exec.is_file() {
        return Err("macOS /usr/bin/sandbox-exec not found".to_owned());
    }
    if !worker_bin.is_file() {
        return Err(format!(
            "parser worker binary `{}` does not exist",
            worker_bin.display()
        ));
    }

    let profile_path = std::env::temp_dir().join(format!(
        "aifina-seatbelt-{}-{}.sb",
        std::process::id(),
        PROFILE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&profile_path, MACOS_SEATBELT_PROFILE)
        .map_err(|e| format!("failed to write Seatbelt profile: {e}"))?;

    struct TempProfileGuard(std::path::PathBuf);
    impl Drop for TempProfileGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _profile_guard = TempProfileGuard(profile_path.clone());

    let effective_schema_dir = schema_dir.map_or_else(
        || std::path::PathBuf::from("/nonexistent"),
        |dir| dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf()),
    );
    let mut argv = build_seatbelt_argv(&profile_path, worker_bin, &effective_schema_dir);
    argv.extend([
        "--rlimit-as-bytes".to_owned(),
        quota.max_memory_bytes.to_string(),
        "--rlimit-cpu-secs".to_owned(),
        quota.max_cpu_seconds.to_string(),
        "--rlimit-nofile".to_owned(),
        if quota.max_cpu_seconds > 10 {
            "32".to_owned()
        } else {
            "16".to_owned()
        },
    ]);

    let mut child = Command::new(sandbox_exec)
        .args(&argv)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn macOS sandbox-exec: {e}"))?;
    let child_pid = Some(child.id());

    let stderr_handle = child.stderr.take().map(|mut err_pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = err_pipe
                .by_ref()
                .take(MAX_STDERR_DRAIN_BYTES as u64)
                .read_to_end(&mut buf);
            let _ = io::copy(&mut err_pipe, &mut io::sink());
            filter_seatbelt_stderr(&String::from_utf8_lossy(&buf))
        })
    });

    let req_clone = request.clone();
    let body_vec = body.to_vec();
    let stdin_handle = child.stdin.take().map(|mut stdin| {
        std::thread::spawn(move || {
            let _ = write_frame(&mut stdin, &req_clone, &body_vec);
            drop(stdin);
        })
    });

    let stdout_handle = child
        .stdout
        .take()
        .map(|mut stdout| std::thread::spawn(move || read_frame::<_, WorkerResponse>(&mut stdout)));

    let watchdog_deadline =
        Instant::now() + Duration::from_secs(quota.max_cpu_seconds.saturating_add(1));
    let killed_flag = Arc::new(AtomicBool::new(false));
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= watchdog_deadline {
                    killed_flag.store(true, Ordering::SeqCst);
                    let _ = child.kill();
                    match child.wait() {
                        Ok(st) => break st,
                        Err(e) => {
                            return Err(format!("wait after macOS watchdog SIGKILL failed: {e}"));
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(format!("try_wait on sandbox-exec child failed: {e}")),
        }
    };

    if let Some(h) = stdin_handle {
        let _ = h.join();
    }
    let stderr_capped = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let (response, response_body) = match stdout_handle.and_then(|h| h.join().ok()) {
        Some(Ok((resp, rbody))) => (Some(resp), rbody),
        _ => (None, Vec::new()),
    };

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
