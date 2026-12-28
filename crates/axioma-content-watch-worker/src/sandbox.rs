//! Each operator-installed provider receives its own empty, network-isolated mount namespace.

use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde::Deserialize;

use super::Result;

#[derive(Deserialize)]
pub(super) struct Tool {
    pub provider: String,
    executable: PathBuf,
    pub sha256: String,
}

pub(super) fn run(tool: &Tool, request: &[u8]) -> Result<Vec<u8>> {
    let mut executable = tempfile::NamedTempFile::new()?;
    let mut src = File::open(&tool.executable)?;
    std::io::copy(&mut src, &mut executable)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        executable
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o500))?;
    }
    let executable = executable.into_temp_path();
    if super::hash(&std::fs::read(&executable)?) != tool.sha256 {
        return Err("provider changed during staging".into());
    }
    let mut input = tempfile::tempfile()?;
    input.write_all(request)?;
    input.rewind()?;
    let mut output = tempfile::tempfile()?;
    let mut args: Vec<OsString> = [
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
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--symlink",
        "usr/bin",
        "/bin",
        "--ro-bind",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    args.push(executable.as_os_str().into());
    args.extend(["/provider", "--", "/provider"].map(OsString::from));
    aifina_parser_sandbox::assert_bwrap_argv_hardened(&args)?;
    let status = Command::new("/usr/bin/timeout")
        .args([
            "--kill-after=1",
            "30",
            "/usr/bin/prlimit",
            "--fsize=4194304",
            "--as=1073741824",
            "--cpu=20",
            "--",
            "/usr/bin/bwrap",
        ])
        .args(args)
        .stdin(input)
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err("isolated provider failed".into());
    }
    output.rewind()?;
    let mut result = Vec::new();
    output.read_to_end(&mut result)?;
    aifina_core::scan_json_strict(&result)?;
    Ok(result)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn content_watch_pinned_worker_receives_only_its_request() -> Result<()> {
        let mut script = tempfile::NamedTempFile::new()?;
        script.write_all(b"#!/usr/bin/sh\nexec /usr/bin/cat\n")?;
        let executable = script.path().to_path_buf();
        let mut tool = Tool {
            provider: "reader".into(),
            sha256: crate::hash(&std::fs::read(&executable)?),
            executable,
        };
        let input = br#"{"text":"official passage"}"#;
        assert_eq!(run(&tool, input)?, input);
        tool.sha256 = "ff".repeat(32);
        assert!(run(&tool, input).is_err());
        Ok(())
    }
}
