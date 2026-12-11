use super::*;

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
