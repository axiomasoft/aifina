use super::*;
use std::io::{Cursor, Write};
#[test]
fn ocr_worker_enforces_stream_and_cell_ceiling() -> Result<(), Box<dyn std::error::Error>> {
    let limits = aifina_ports::SandboxQuota::default_spreadsheet();
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (path, xml) in [
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="Items" r:id="r1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet.xml"/></Relationships>"#,
        ),
        (
            "xl/worksheets/sheet.xml",
            r#"<worksheet><dimension ref="A1:B250001"/><sheetData/></worksheet>"#,
        ),
    ] {
        archive.start_file(path, zip::write::SimpleFileOptions::default())?;
        archive.write_all(xml.as_bytes())?;
    }
    let bytes = archive.finish()?.into_inner();
    for (ceiling, detail) in [(5, "byte"), (limits.max_uncompressed_bytes, "500000")] {
        let request = WorkerRequest::ParseSpreadsheet {
            format: "xlsx".into(),
            max_cells: u64::MAX,
            max_uncompressed_bytes: ceiling,
            max_zip_ratio: limits.max_zip_ratio,
        };
        let (reply, _) = dispatch_worker_request(request, &bytes, Path::new("/schemas"), &[]);
        assert_eq!(
            reply.problem_code.as_deref(),
            Some("aifina.parser.tabular_bomb_rejected")
        );
        assert!(
            reply.detail.as_deref().is_some_and(|s| s.contains(detail)),
            "{:?}",
            reply.detail
        );
    }
    Ok(())
}
