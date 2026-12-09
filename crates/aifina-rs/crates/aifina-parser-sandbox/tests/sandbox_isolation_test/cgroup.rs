use super::*;

#[cfg(target_os = "linux")]
#[test]
fn test_r2_regression_cgroup_fail_closed_and_large_spreadsheet_body_over_64kib()
-> Result<(), String> {
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_aifina-parser-sandbox-probe"));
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
