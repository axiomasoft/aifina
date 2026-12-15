//! Run the real AFSB probe in Docker without nested namespaces.
#![cfg(target_os = "linux")]
use aifina_parser_sandbox::{SandboxedParserHost, WorkerRequest};
use aifina_ports::SandboxQuota;
use std::process::Command;

#[test]
fn container_enforces_filesystem_and_syscall_policy() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    std::fs::copy(
        env!("CARGO_BIN_EXE_aifina-parser-sandbox-probe"),
        tmp.path().join("worker"),
    )?;
    std::fs::write(
        tmp.path().join("Dockerfile"),
        r#"FROM postgres:19.0-trixie
COPY --chmod=755 worker /worker
ENTRYPOINT ["/worker"]
"#,
    )?;
    let image = format!("parser-probe:{}", std::process::id());
    assert!(
        Command::new("docker")
            .args(["build", "-q", "-t", &image])
            .arg(tmp.path())
            .status()?
            .success()
    );
    let host = SandboxedParserHost::container(image.to_owned(), None);
    let run = |req| host.execute_raw(&SandboxQuota::default_spreadsheet(), &req, &[]);
    let ok = run(WorkerRequest::PreflightProbe)?;
    assert_eq!(ok.exit_code, Some(0), "{}", ok.stderr_capped);
    assert_eq!(
        ok.response_body,
        br#"{"ok":true,"sandbox":"aifina-parser-worker"}"#
    );
    let denied = run(WorkerRequest::SandboxSelfTest {
        action: "read_system_file".into(),
    })?;
    assert_eq!(denied.response.map(|r| r.ok), Some(true));
    let blocked = run(WorkerRequest::SandboxSelfTest {
        action: "socket".into(),
    })?;
    assert_eq!(blocked.terminating_signal, Some(libc::SIGSYS));
    assert!(
        Command::new("docker")
            .args(["image", "rm", &image])
            .status()?
            .success()
    );
    Ok(())
}
