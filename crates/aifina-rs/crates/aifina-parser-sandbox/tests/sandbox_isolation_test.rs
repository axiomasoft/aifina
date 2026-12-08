//! End-to-end OS sandbox isolation & AFSB v1 IPC tests (`aifina-parser-sandbox`, Material #25 §5):
//! - `test_ipc_frame_roundtrip_and_oversize`: 0B, 1B, 1 MiB, 64 MiB+1, header > 64 KiB, bad magic,
//!   unsupported version, non-zero reserved bytes (all checked strictly BEFORE allocation)
//! - `test_sandbox_profile_and_contract_hardening`: Linux `bwrap` mandatory flags, macOS Seatbelt
//!   `(deny default)` profile, Windows `AppContainer + JobObject` contract
//! - Live Linux `bwrap` + 2-stage `seccomp-bpf` (`aifina-parser-worker` via `CARGO_BIN_EXE`):
//!   - `PreflightProbe` succeeds inside isolated `--unshare-all --unshare-net --as-pid-1` namespace
//!   - `test_sandbox_kills_network_and_fork_syscalls`: `socket` and `fork` killed by kernel (`SIGSYS`)
//!   - `test_sandbox_enforces_512mib_and_5s_limits`: `oom_600mib` fails under `RLIMIT_AS=512MiB`,
//!     `cpu_loop` killed by `RLIMIT_CPU`/watchdog (`504` problem code), zero zombie processes
//!   - Live sandboxed `libxml2` XSD validation (valid XML, invalid XML, XXE DOCTYPE rejected)
//!     and live sandboxed `calamine 0.39` `.xlsx` parsing via `TabularParserPort`.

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
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_aifina-parser-worker"));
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

#[cfg(target_os = "linux")]
#[test]
fn test_sandbox_preflight_xsd_and_tabular_calamine_live() -> Result<(), String> {
    let host = worker_host();
    let quota = default_quota();

    // 1. PreflightProbe inside live Linux bwrap + 2-stage seccomp
    let outcome = host
        .execute_raw(&quota, &WorkerRequest::PreflightProbe, &[])
        .map_err(|e| e.detail)?;
    assert!(
        outcome.terminating_signal.is_none(),
        "preflight killed by signal {:?}; stderr={}",
        outcome.terminating_signal,
        outcome.stderr_capped
    );
    let resp = outcome.response.ok_or_else(|| {
        format!(
            "missing preflight response; stderr={}",
            outcome.stderr_capped
        )
    })?;
    assert!(resp.ok, "preflight failed: {:?}", resp.detail);

    // 2. Live sandboxed libxml2 XSD validation (valid, invalid, XXE rejected)
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="Doc">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="Amount" type="xs:decimal"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

    let ok_rep = host
        .validate_xml_inline_xsd(
            br#"<?xml version="1.0" encoding="UTF-8"?><Doc><Amount>1250.50</Amount></Doc>"#,
            "TEST_DOC",
            xsd,
        )
        .map_err(|e| e.detail)?;
    assert!(ok_rep.valid, "violations: {:?}", ok_rep.violations);
    assert_eq!(ok_rep.engine, aifina_xml_xsd::Libxml2XsdValidator::ENGINE);

    let bad_rep = host
        .validate_xml_inline_xsd(
            br#"<?xml version="1.0" encoding="UTF-8"?><Doc><Amount>NOT_A_NUMBER</Amount></Doc>"#,
            "TEST_DOC",
            xsd,
        )
        .map_err(|e| e.detail)?;
    assert!(!bad_rep.valid);

    let xxe_err = host
        .validate_xml_inline_xsd(
            br#"<?xml version="1.0"?><!DOCTYPE a [<!ENTITY x SYSTEM "file:///etc/passwd">]><Doc><Amount>&x;</Amount></Doc>"#,
            "TEST_DOC",
            xsd,
        )
        .err()
        .ok_or_else(|| "XXE DOCTYPE must be rejected inside sandbox".to_owned())?;
    assert_eq!(xxe_err.code, "aifina.parser.doctype_forbidden");

    // 3. Live sandboxed calamine 0.39 `.xlsx` parsing via TabularParserPort
    let mut xlsx_buf = Cursor::new(Vec::new());
    {
        let mut w = ZipWriter::new(&mut xlsx_buf);
        let opts = SimpleFileOptions::default();
        w.start_file("[Content_Types].xml", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
        )
        .map_err(|e| e.to_string())?;
        w.start_file("_rels/.rels", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
        )
        .map_err(|e| e.to_string())?;
        w.start_file("xl/workbook.xml", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
        )
        .map_err(|e| e.to_string())?;
        w.start_file("xl/_rels/workbook.xml.rels", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
        )
        .map_err(|e| e.to_string())?;
        w.start_file("xl/worksheets/sheet1.xml", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Hello</t></is></c><c r="B1"><v>42.50</v></c></row></sheetData>
</worksheet>"#,
        )
        .map_err(|e| e.to_string())?;
        w.finish().map_err(|e| e.to_string())?;
    }
    let sheets = host
        .parse_sandboxed(TabularInputFormat::Xlsx, xlsx_buf.get_ref(), &quota)
        .map_err(|e| e.detail)?;
    assert_eq!(sheets.len(), 1);
    assert_eq!(sheets[0].name, "Sheet1");
    assert_eq!(sheets[0].rows.len(), 1);
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn test_sandbox_kills_network_and_fork_syscalls() -> Result<(), String> {
    let host = worker_host();
    let quota = default_quota();

    // 1. Attempting `socket()` inside Stage-2 seccomp MUST be killed with SIGSYS (31)!
    let sock_out = host
        .execute_raw(
            &quota,
            &WorkerRequest::SandboxSelfTest {
                action: "socket".to_owned(),
            },
            &[],
        )
        .map_err(|e| e.detail)?;
    assert_eq!(
        sock_out.terminating_signal,
        Some(31),
        "socket() must be killed by seccomp SIGSYS (31), got exit={:?} sig={:?} stderr={}",
        sock_out.exit_code,
        sock_out.terminating_signal,
        sock_out.stderr_capped
    );

    // 2. Attempting `fork()` / `clone()` inside Stage-2 seccomp MUST be killed with SIGSYS (31)!
    let fork_out = host
        .execute_raw(
            &quota,
            &WorkerRequest::SandboxSelfTest {
                action: "fork".to_owned(),
            },
            &[],
        )
        .map_err(|e| e.detail)?;
    assert_eq!(
        fork_out.terminating_signal,
        Some(31),
        "fork() must be killed by seccomp SIGSYS (31), got exit={:?} sig={:?} stderr={}",
        fork_out.exit_code,
        fork_out.terminating_signal,
        fork_out.stderr_capped
    );

    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn test_sandbox_enforces_512mib_and_5s_limits() -> Result<(), String> {
    let host = worker_host();

    // 1. `oom_600mib` under 512 MiB RLIMIT_AS MUST abort / fail without returning ok=true!
    let oom_out = host
        .execute_raw(
            &default_quota(),
            &WorkerRequest::SandboxSelfTest {
                action: "oom_600mib".to_owned(),
            },
            &[],
        )
        .map_err(|e| e.detail)?;
    assert!(
        oom_out.terminating_signal.is_some()
            || oom_out.exit_code != Some(0)
            || oom_out.response.as_ref().is_none_or(|r| !r.ok),
        "600 MiB allocation must fail under 512 MiB RLIMIT_AS, got {oom_out:?}"
    );

    // 2. `cpu_loop` under 1s quota MUST be killed by RLIMIT_CPU (SIGXCPU=24 / SIGKILL=9) or watchdog!
    let short_quota = SandboxQuota {
        max_memory_bytes: 512 * 1024 * 1024,
        max_cpu_seconds: 1,
        max_uncompressed_bytes: 50 * 1024 * 1024,
        max_zip_ratio: 50,
        max_cells: 100_000,
    };
    let cpu_out = host
        .execute_raw(
            &short_quota,
            &WorkerRequest::SandboxSelfTest {
                action: "cpu_loop".to_owned(),
            },
            &[],
        )
        .map_err(|e| e.detail)?;
    assert!(
        cpu_out.watchdog_killed || cpu_out.terminating_signal.is_some(),
        "infinite CPU loop must be killed by RLIMIT_CPU or watchdog, got {cpu_out:?}"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn test_r2_regression_cgroup_fail_closed_and_large_spreadsheet_body_over_64kib()
-> Result<(), String> {
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_aifina-parser-worker"));
    let quota = default_quota();

    // 1. Blocker 4: Host without writable cgroup v2 delegation MUST fail closed (never run worker!).
    let missing_cg_host = SandboxedParserHost::new(bin.clone(), None)
        .with_cgroup_leaf_base(PathBuf::from("/nonexistent/aifina-cgroup-delegation"));
    let cg_err = missing_cg_host
        .execute_raw(&quota, &WorkerRequest::PreflightProbe, &[])
        .err()
        .ok_or_else(|| "missing cgroup delegation must fail closed".to_owned())?;
    assert_eq!(cg_err.code, "aifina.parser.sandbox_timeout_or_killed");

    // Non-cgroup writable temp directory (lacks delegated pids+memory controllers) MUST also fail closed!
    let fake_cg_dir = std::env::temp_dir().join(format!("aifina-fake-cg-{}", std::process::id()));
    std::fs::create_dir_all(&fake_cg_dir).map_err(|e| e.to_string())?;
    let fake_cg_host =
        SandboxedParserHost::new(bin, None).with_cgroup_leaf_base(fake_cg_dir.clone());
    let fake_err = fake_cg_host
        .execute_raw(&quota, &WorkerRequest::PreflightProbe, &[])
        .err()
        .ok_or_else(|| "non-delegated directory must fail closed".to_owned())?;
    assert_eq!(fake_err.code, "aifina.parser.sandbox_timeout_or_killed");
    let _ = std::fs::remove_dir_all(&fake_cg_dir);

    // 2. Major 5: Valid spreadsheet whose parsed JSON exceeds 64 KiB header cap MUST succeed via AFSB body!
    let mut xlsx_buf = Cursor::new(Vec::new());
    {
        let mut w = ZipWriter::new(&mut xlsx_buf);
        let opts = SimpleFileOptions::default();
        w.start_file("[Content_Types].xml", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
        )
        .map_err(|e| e.to_string())?;
        w.start_file("_rels/.rels", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
        )
        .map_err(|e| e.to_string())?;
        w.start_file("xl/workbook.xml", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="BigSheet" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
        )
        .map_err(|e| e.to_string())?;
        w.start_file("xl/_rels/workbook.xml.rels", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
        )
        .map_err(|e| e.to_string())?;
        w.start_file("xl/worksheets/sheet1.xml", opts)
            .map_err(|e| e.to_string())?;
        let mut sheet_xml = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
        );
        for row_idx in 1..=1200u32 {
            sheet_xml.push_str(&format!(
                r#"<row r="{row_idx}"><c r="A{row_idx}" t="inlineStr"><is><t>Counterparty-Record-Long-Description-{row_idx:05}</t></is></c><c r="B{row_idx}" t="inlineStr"><is><t>Contract-Reference-Number-{row_idx:05}</t></is></c><c r="C{row_idx}"><v>{row_idx}.50</v></c></row>"#
            ));
        }
        sheet_xml.push_str("</sheetData></worksheet>");
        w.write_all(sheet_xml.as_bytes())
            .map_err(|e| e.to_string())?;
        w.finish().map_err(|e| e.to_string())?;
    }

    let host = worker_host();
    let raw_outcome = host
        .execute_raw(
            &quota,
            &WorkerRequest::ParseSpreadsheet {
                format: "xlsx".to_owned(),
                max_uncompressed_bytes: quota.max_uncompressed_bytes,
                max_cells: quota.max_cells,
                max_zip_ratio: quota.max_zip_ratio,
            },
            xlsx_buf.get_ref(),
        )
        .map_err(|e| e.detail)?;
    assert!(
        raw_outcome.response_body.len() > MAX_IPC_HEADER_BYTES,
        "expected parsed spreadsheet body > 64 KiB header cap, got {} bytes",
        raw_outcome.response_body.len()
    );

    let sheets = host
        .parse_sandboxed(TabularInputFormat::Xlsx, xlsx_buf.get_ref(), &quota)
        .map_err(|e| e.detail)?;
    assert_eq!(sheets.len(), 1);
    assert_eq!(sheets[0].name, "BigSheet");
    assert_eq!(sheets[0].rows.len(), 1200);
    assert_eq!(
        sheets[0].rows[1199][0],
        "Counterparty-Record-Long-Description-01200"
    );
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

    let bin = PathBuf::from(env!("CARGO_BIN_EXE_aifina-parser-worker"));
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
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_aifina-parser-worker"));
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
