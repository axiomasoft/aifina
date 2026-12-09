//! End-to-end OS sandbox isolation & AFSB v1 IPC tests (`aifina-parser-sandbox`, Material #25 §5):
//! - `test_ipc_frame_roundtrip_and_oversize`: 0B, 1B, 1 MiB, 64 MiB+1, header > 64 KiB, bad magic,
//!   unsupported version, non-zero reserved bytes (all checked strictly BEFORE allocation)
//! - `test_sandbox_profile_and_contract_hardening`: Linux `bwrap` mandatory flags, macOS Seatbelt
//!   `(deny default)` profile, Windows `AppContainer + JobObject` contract
//! - Live Linux `bwrap` + 2-stage `seccomp-bpf` (`aifina-parser-sandbox-probe` via `CARGO_BIN_EXE`):
//!   - `PreflightProbe` succeeds inside isolated `--unshare-all --unshare-net --as-pid-1` namespace
//!   - `test_sandbox_kills_network_and_fork_syscalls`: `socket` and `fork` killed by kernel (`SIGSYS`)
//!   - `test_sandbox_enforces_512mib_and_5s_limits`: `oom_600mib` fails under `RLIMIT_AS=512MiB`,
//!     `cpu_loop` killed by `RLIMIT_CPU`/watchdog (`504` problem code), zero zombie processes
//!   - Live sandboxed `libxml2` XSD validation (valid XML, invalid XML, XXE DOCTYPE rejected)
//!     and live sandboxed `calamine 0.39` `.xlsx` parsing via `TabularParserPort`.

#[path = "sandbox_isolation_test/cgroup.rs"]
mod cgroup;
#[path = "sandbox_isolation_test/worker.rs"]
mod worker;

use std::ffi::OsString;
use std::io::{Cursor, Write};
use std::path::PathBuf;

use aifina_parser_sandbox::{
    IPC_MAGIC, IPC_VERSION, MACOS_SEATBELT_PROFILE, MAX_IPC_FRAME_BYTES, MAX_IPC_HEADER_BYTES,
    PROCESS_CREATION_CHILD_PROCESS_RESTRICTED,
    PROCESS_CREATION_MITIGATION_POLICY_PROHIBIT_DYNAMIC_CODE_ALWAYS_ON,
    PROCESS_CREATION_MITIGATION_POLICY_WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON, SandboxedParserHost,
    WorkerRequest, WorkerResponse, assert_bwrap_argv_hardened, assert_seatbelt_profile_hardened,
    build_seatbelt_argv, build_windows_worker_cmdline,
    build_windows_worker_cmdline_with_schema_dir, filter_seatbelt_stderr, read_frame,
    windows_contract_for_quota, write_frame,
};
use aifina_ports::{
    SandboxQuota, TabularInputFormat, TabularParserPort, XsdValidationReport, XsdValidator,
};
use zip::write::{SimpleFileOptions, ZipWriter};

fn default_quota() -> SandboxQuota {
    SandboxQuota {
        max_memory_bytes: 512 * 1024 * 1024,
        max_cpu_seconds: 5,
        max_uncompressed_bytes: 50 * 1024 * 1024,
        max_zip_ratio: 50,
        max_cells: 100_000,
    }
}

fn worker_host() -> SandboxedParserHost {
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_aifina-parser-sandbox-probe"));
    SandboxedParserHost::new(bin, None)
}

#[test]
fn test_ipc_frame_roundtrip_and_oversize() -> Result<(), String> {
    // 1. Roundtrip for 0B, 1B, and 1 MiB payloads.
    for size in [0usize, 1usize, 1024 * 1024usize] {
        let body = vec![0xA5u8; size];
        let req = WorkerRequest::PreflightProbe;
        let mut wire = Vec::new();
        write_frame(&mut wire, &req, &body).map_err(|e| e.to_string())?;
        let (decoded_req, decoded_body): (WorkerRequest, Vec<u8>) =
            read_frame(&mut Cursor::new(&wire)).map_err(|e| e.to_string())?;
        assert_eq!(decoded_req, req);
        assert_eq!(decoded_body.len(), size);
        assert_eq!(decoded_body, body);
    }

    // 2. Oversize body (64 MiB + 1) rejected strictly BEFORE allocation on read_frame!
    let mut bad_body_len = [0u8; 16];
    bad_body_len[0..4].copy_from_slice(&IPC_MAGIC);
    bad_body_len[4..6].copy_from_slice(&IPC_VERSION.to_le_bytes());
    bad_body_len[8..12].copy_from_slice(&2u32.to_le_bytes());
    let over_body = u32::try_from(MAX_IPC_FRAME_BYTES + 1).map_err(|e| e.to_string())?;
    bad_body_len[12..16].copy_from_slice(&over_body.to_le_bytes());
    assert!(read_frame::<_, WorkerRequest>(&mut Cursor::new(&bad_body_len)).is_err());

    // 3. Oversize header (64 KiB + 1) rejected strictly BEFORE allocation!
    let mut bad_hdr_len = [0u8; 16];
    bad_hdr_len[0..4].copy_from_slice(&IPC_MAGIC);
    bad_hdr_len[4..6].copy_from_slice(&IPC_VERSION.to_le_bytes());
    let over_hdr = u32::try_from(MAX_IPC_HEADER_BYTES + 1).map_err(|e| e.to_string())?;
    bad_hdr_len[8..12].copy_from_slice(&over_hdr.to_le_bytes());
    assert!(read_frame::<_, WorkerRequest>(&mut Cursor::new(&bad_hdr_len)).is_err());

    // 4. Bad magic, unsupported version, and non-zero reserved bytes rejected!
    let mut bad_magic = [0u8; 16];
    bad_magic[0..4].copy_from_slice(b"NOPE");
    bad_magic[4..6].copy_from_slice(&IPC_VERSION.to_le_bytes());
    assert!(read_frame::<_, WorkerRequest>(&mut Cursor::new(&bad_magic)).is_err());

    let mut bad_ver = [0u8; 16];
    bad_ver[0..4].copy_from_slice(&IPC_MAGIC);
    bad_ver[4..6].copy_from_slice(&99u16.to_le_bytes());
    assert!(read_frame::<_, WorkerRequest>(&mut Cursor::new(&bad_ver)).is_err());

    let mut bad_reserved = [0u8; 16];
    bad_reserved[0..4].copy_from_slice(&IPC_MAGIC);
    bad_reserved[4..6].copy_from_slice(&IPC_VERSION.to_le_bytes());
    bad_reserved[6..8].copy_from_slice(&[0x01, 0x00]);
    bad_reserved[8..12].copy_from_slice(&2u32.to_le_bytes());
    assert!(read_frame::<_, WorkerRequest>(&mut Cursor::new(&bad_reserved)).is_err());

    Ok(())
}

#[test]
fn test_cross_platform_sandbox_profiles_hardened() -> Result<(), String> {
    assert_seatbelt_profile_hardened(MACOS_SEATBELT_PROFILE)?;

    let win = windows_contract_for_quota(&default_quota());
    assert_eq!(win.proc_thread_attribute_count, 4);
    assert_eq!(win.active_process_limit, 1);
    assert_eq!(win.memory_limit_bytes, 512 * 1024 * 1024);
    assert_eq!(
        win.mitigation_policy_mask,
        PROCESS_CREATION_MITIGATION_POLICY_PROHIBIT_DYNAMIC_CODE_ALWAYS_ON
            | PROCESS_CREATION_MITIGATION_POLICY_WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON
    );
    assert_eq!(
        win.child_process_policy,
        PROCESS_CREATION_CHILD_PROCESS_RESTRICTED
    );
    let win_cmd = build_windows_worker_cmdline(
        std::path::Path::new(r"C:\Program Files\AiFina\aifina-parser-worker.exe"),
        &default_quota(),
    );
    assert!(win_cmd.contains("--rlimit-as-bytes 536870912"));
    assert!(win_cmd.contains("--rlimit-cpu-secs 5"));

    let filtered = filter_seatbelt_stderr(
        "WARNING: sandbox-exec is deprecated and will be removed\nactual worker diagnostic",
    );
    assert_eq!(filtered, "actual worker diagnostic");

    let sample_argv: Vec<OsString> = [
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
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    assert_bwrap_argv_hardened(&sample_argv)?;
    Ok(())
}

#[test]
fn test_r3_m4_desktop_schema_dir_argv_cli_and_live_worker_lookup() -> Result<(), String> {
    // 1. macOS Seatbelt argv passes BOTH `-D SCHEMA_DIR=...` AND worker `--schema-dir ...`.
    let custom_dir = std::path::Path::new("/opt/aifina/custom-schemas");
    let sb_argv = build_seatbelt_argv(
        std::path::Path::new("/tmp/test.sb"),
        std::path::Path::new("/opt/aifina/aifina-parser-worker"),
        custom_dir,
    );
    assert!(sb_argv.contains(&format!("SCHEMA_DIR={}", custom_dir.display())));
    let flag_pos = sb_argv
        .iter()
        .position(|a| a == "--schema-dir")
        .ok_or_else(|| "Seatbelt argv missing --schema-dir for worker".to_owned())?;
    assert_eq!(
        sb_argv.get(flag_pos + 1).map(String::as_str),
        Some("/opt/aifina/custom-schemas")
    );

    // 2. Windows worker cmdline includes `--schema-dir "<dir>"` when configured.
    let win_cmd = build_windows_worker_cmdline_with_schema_dir(
        std::path::Path::new(r"C:\Program Files\AiFina\aifina-parser-worker.exe"),
        Some(std::path::Path::new(r"C:\ProgramData\AiFina\schemas\")),
        &default_quota(),
    );
    assert!(win_cmd.contains(r#"--schema-dir "C:\ProgramData\AiFina\schemas""#));

    // 3. Worker CLI arg parser extracts `--schema-dir` and `resolve_schema_file` blocks traversal.
    let parsed_args = vec![
        "aifina-parser-worker".to_owned(),
        "--schema-dir".to_owned(),
        "/custom/xsd".to_owned(),
        "--rlimit-cpu-secs".to_owned(),
        "9".to_owned(),
    ];
    let (limits, parsed_dir) = aifina_parser_sandbox::worker::parse_worker_cli_args(&parsed_args);
    assert_eq!(limits.rlimit_cpu_secs, 9);
    assert_eq!(parsed_dir, PathBuf::from("/custom/xsd"));
    assert!(
        aifina_parser_sandbox::worker::resolve_schema_file(custom_dir, "../etc/passwd").is_err()
    );
    assert!(aifina_parser_sandbox::worker::resolve_schema_file(custom_dir, "a/b").is_err());
    assert!(aifina_parser_sandbox::worker::resolve_schema_file(custom_dir, r"a\b").is_err());

    // 4. Live worker binary reads named XSD from `--schema-dir <temp_dir>` (non-`/schemas` path!).
    let xsd_dir = std::env::temp_dir().join(format!("aifina-r3-m4-xsd-{}", std::process::id()));
    std::fs::create_dir_all(&xsd_dir).map_err(|e| e.to_string())?;
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="Invoice">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="Total" type="xs:decimal"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    std::fs::write(xsd_dir.join("CUSTOM_M4_DOC.xsd"), xsd).map_err(|e| e.to_string())?;

    let bin = PathBuf::from(env!("CARGO_BIN_EXE_aifina-parser-sandbox-probe"));
    let mut child = std::process::Command::new(&bin)
        .arg("--schema-dir")
        .arg(&xsd_dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn worker directly: {e}"))?;
    {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "missing worker stdin".to_owned())?;
        write_frame(
            &mut stdin,
            &WorkerRequest::ValidateXsd {
                schema_id: "CUSTOM_M4_DOC".to_owned(),
                xsd_xml: None,
            },
            br#"<?xml version="1.0" encoding="UTF-8"?><Invoice><Total>420.00</Total></Invoice>"#,
        )
        .map_err(|e| e.to_string())?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("worker wait failed: {e}"))?;
    assert!(
        output.status.success(),
        "direct worker --schema-dir failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let (resp, resp_body): (WorkerResponse, Vec<u8>) =
        read_frame(&mut Cursor::new(&output.stdout)).map_err(|e| e.to_string())?;
    assert!(resp.ok, "named XSD validation failed: {:?}", resp.detail);
    let rep: XsdValidationReport = serde_json::from_slice(&resp_body).map_err(|e| e.to_string())?;
    assert!(rep.valid, "violations: {:?}", rep.violations);
    assert_eq!(rep.schema_id, "CUSTOM_M4_DOC");

    // 5. Also verify live sandboxed named XSD via `SandboxedParserHost` (`XsdValidator::validate`)!
    #[cfg(target_os = "linux")]
    {
        let host = SandboxedParserHost::new(bin, Some(xsd_dir.clone()));
        let sandbox_rep = host
            .validate(
                br#"<?xml version="1.0" encoding="UTF-8"?><Invoice><Total>999.95</Total></Invoice>"#,
                "CUSTOM_M4_DOC",
            )
            .map_err(|e| e.detail)?;
        assert!(sandbox_rep.valid);
    }

    let _ = std::fs::remove_dir_all(&xsd_dir);
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn test_r3_b4_spoofed_ordinary_fs_cgroup_dir_rejected_without_creating_files() -> Result<(), String>
{
    let spoof_dir =
        std::env::temp_dir().join(format!("aifina-r3-b4-spoof-cg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&spoof_dir);
    std::fs::create_dir_all(&spoof_dir).map_err(|e| e.to_string())?;
    // Spoof a fake `cgroup.subtree_control` file on ordinary tmpfs/ext4!
    std::fs::write(spoof_dir.join("cgroup.subtree_control"), b"pids memory\n")
        .map_err(|e| e.to_string())?;

    // 1. `resolve_cgroup_leaf_base` MUST reject non-cgroup2fs via `statfs(CGROUP2_SUPER_MAGIC)`.
    let resolve_err =
        aifina_parser_sandbox::bwrap_runner::resolve_cgroup_leaf_base(Some(&spoof_dir))
            .err()
            .ok_or_else(|| "spoofed ordinary filesystem cgroup dir must be rejected".to_owned())?;
    assert!(
        resolve_err.contains("cgroup2fs") || resolve_err.contains("CGROUP2_SUPER_MAGIC"),
        "expected cgroup2fs statfs rejection, got: {resolve_err}"
    );

    // 2. `attach_leaf_cgroup_in_base` MUST also reject and MUST NOT create any leaf or control files.
    let attach_err = aifina_parser_sandbox::bwrap_runner::attach_leaf_cgroup_in_base(
        &spoof_dir,
        std::process::id(),
        64 * 1024 * 1024,
    )
    .err()
    .ok_or_else(|| "attach_leaf_cgroup_in_base must reject ordinary filesystem".to_owned())?;
    assert!(
        attach_err.contains("cgroup2fs") || attach_err.contains("CGROUP2_SUPER_MAGIC"),
        "expected cgroup2fs rejection, got: {attach_err}"
    );

    // 3. Full `SandboxedParserHost` execution against spoofed dir MUST fail closed.
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_aifina-parser-sandbox-probe"));
    let host = SandboxedParserHost::new(bin, None).with_cgroup_leaf_base(spoof_dir.clone());
    let host_err = host
        .execute_raw(&default_quota(), &WorkerRequest::PreflightProbe, &[])
        .err()
        .ok_or_else(|| "SandboxedParserHost must fail closed on spoofed cgroup dir".to_owned())?;
    assert_eq!(host_err.code, "aifina.parser.sandbox_timeout_or_killed");

    // 4. Confirm ZERO leaf dirs or `pids.max` / `memory.max` / `cgroup.procs` files were created.
    let entries: Vec<_> = std::fs::read_dir(&spoof_dir)
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    assert_eq!(
        entries.len(),
        1,
        "only the spoofed cgroup.subtree_control should exist; found {} entries",
        entries.len()
    );

    let _ = std::fs::remove_dir_all(&spoof_dir);
    Ok(())
}
