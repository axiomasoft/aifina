//! Isolated, single-frame workbook intake.
use crate::{MAX_IPC_FRAME_BYTES, SandboxedParserHost, WorkerRequest, WorkerResponse};
use aifina_core::ProblemDetails;
use aifina_ports::SandboxQuota;
use aifina_xml_xsd::{
    XmlXsdError,
    spreadsheet_calamine::{CalamineParseOptions, CellValue, parse_calamine_bounded},
    zip_bomb_guard::{ZipGuardPolicy, stream_zip_reader},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;

/// The file type declared by the uploader.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum WorkbookFormat {
    /// OOXML workbook.
    Xlsx,
    /// Binary workbook.
    Xlsb,
    /// ZIP containing a single workbook.
    Zip,
}

/// A named table retaining the physical column index for each header.
#[derive(Debug, Serialize, Deserialize)]
pub struct WorkbookSheet {
    /// Source worksheet name.
    pub name: String,
    /// Zero-based source positions and column labels.
    pub columns: BTreeMap<usize, String>,
    /// Values associated with their original headers.
    pub rows: Vec<BTreeMap<String, String>>,
}

/// Decode named records while retaining the source sheet for each row.
pub fn map_records<T, E>(
    sheets: Vec<WorkbookSheet>,
    mut decode: impl FnMut(&str, BTreeMap<String, String>) -> Result<T, E>,
) -> Result<Vec<T>, E> {
    let mut records = Vec::new();
    for sheet in sheets {
        for row in sheet.rows {
            records.push(decode(&sheet.name, row)?);
        }
    }
    Ok(records)
}

impl SandboxedParserHost {
    /// Parse one workbook in a fresh isolated worker.
    pub fn workbook_rows(
        &self,
        format: WorkbookFormat,
        quota: &SandboxQuota,
        bytes: &[u8],
    ) -> Result<Vec<WorkbookSheet>, ProblemDetails> {
        let request = WorkerRequest::ParseTabularBatch {
            format,
            quota: quota.clone(),
        };
        let outcome = self.execute_raw(quota, &request, bytes)?;
        serde_json::from_value(crate::extract_worker_payload(outcome)?)
            .map_err(|e| ProblemDetails::from_code("aifina.parser.invalid_response", e.to_string()))
    }
}

fn invalid(message: impl ToString) -> XmlXsdError {
    XmlXsdError::InvalidInput(message.to_string())
}

pub(crate) fn response(
    format: WorkbookFormat,
    quota: &SandboxQuota,
    body: &[u8],
) -> Result<(WorkerResponse, Vec<u8>), XmlXsdError> {
    if body.len() > MAX_IPC_FRAME_BYTES {
        return Err(invalid("input exceeds AFSB ceiling"));
    }
    let ratio = u64::from(quota.max_zip_ratio.min(50));
    let mut policy = ZipGuardPolicy {
        max_unpacked_bytes: quota.max_uncompressed_bytes.min(body.len() as u64 * ratio),
        max_compression_ratio: ratio,
        max_entries: 64,
        ..ZipGuardPolicy::spreadsheet_strict()
    }
    .clamped_to(ZipGuardPolicy::spreadsheet_strict());
    let mut nested = Vec::new();
    let mut expected = format;
    let bytes = if format == WorkbookFormat::Zip {
        let outer = stream_zip_reader(
            Cursor::new(body),
            body.len() as u64,
            &policy,
            |entry, reader| {
                if expected != WorkbookFormat::Zip {
                    return Err(invalid("expected one workbook"));
                }
                expected = match entry.name.to_ascii_lowercase().rsplit('.').next() {
                    Some("xlsx") => WorkbookFormat::Xlsx,
                    Some("xlsb") => WorkbookFormat::Xlsb,
                    _ => return Err(invalid("unexpected attachment")),
                };
                reader.read_to_end(&mut nested).map_err(invalid)?;
                Ok(())
            },
        )?;
        policy.max_unpacked_bytes -= outer.total_unpacked_bytes;
        policy.max_entries -= outer.entry_count;
        nested.as_slice()
    } else {
        body
    };
    let inner = aifina_xml_xsd::zip_bomb_guard::inspect_zip_archive(bytes, &policy)?;
    let has = |name| inner.entries.iter().any(|e| e.name == name);
    if !matches!(
        (expected, has("xl/workbook.xml"), has("xl/workbook.bin")),
        (WorkbookFormat::Xlsx, true, false) | (WorkbookFormat::Xlsb, false, true)
    ) || has("content.xml")
    {
        return Err(invalid("workbook format mismatch"));
    }
    let max_cells = quota.max_cells.min(50_000) as usize;
    let options = CalamineParseOptions {
        max_rows: 5_000,
        max_cells,
        expand_merged_cells: false,
        ..Default::default()
    };
    // The verified inner package may have more ZIP header bytes than expanded cell data.
    policy.max_unpacked_bytes = policy.max_unpacked_bytes.max(bytes.len() as u64);
    let parsed = parse_calamine_bounded(bytes, &options, policy)?;
    let mut sheets = Vec::new();
    let mut remaining = MAX_IPC_FRAME_BYTES;
    for sheet in parsed.sheets {
        let mut table = WorkbookSheet {
            name: sheet.name,
            columns: BTreeMap::new(),
            rows: Vec::new(),
        };
        for (index, row) in sheet.rows.into_iter().enumerate() {
            let mut fields = BTreeMap::new();
            for cell in row.cells {
                let text = match cell.value {
                    CellValue::Text { value } => value,
                    CellValue::Int { value } => value.to_string(),
                    CellValue::Bool { value } => value.to_string(),
                    CellValue::Empty => continue,
                    CellValue::Decimal { decimal_str, .. } if expected == WorkbookFormat::Xlsx => {
                        decimal_str
                    }
                    CellValue::Decimal { .. } => {
                        return Err(invalid("XLSB numbers require text or integer storage"));
                    }
                };
                if index == 0 {
                    table.columns.insert(cell.col, text);
                } else {
                    let key = table
                        .columns
                        .get(&cell.col)
                        .ok_or_else(|| invalid("missing column header"))?;
                    remaining = remaining
                        .checked_sub(key.len() + text.len())
                        .ok_or_else(|| invalid("response exceeds AFSB ceiling"))?;
                    fields.insert(key.clone(), text);
                }
            }
            if index == 0
                && table.columns.values().collect::<BTreeSet<_>>().len() != table.columns.len()
            {
                return Err(invalid("duplicate headers"));
            }
            if !fields.is_empty() {
                table.rows.push(fields);
            }
        }
        sheets.push(table);
    }
    // AFSB writes into one fixed-capacity frame. A full slice returns WriteZero.
    let mut frame = vec![0; MAX_IPC_FRAME_BYTES];
    let mut output = Cursor::new(frame.as_mut_slice());
    serde_json::to_writer(&mut output, &sheets).map_err(invalid)?;
    let len = output.position() as usize;
    frame.truncate(len);
    let reply = WorkerResponse {
        ok: true,
        problem_code: None,
        detail: None,
        payload: serde_json::Value::Null,
    };
    Ok((reply, frame))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_xml_xsd::encoding_1c::parse_decimal_to_minor_i64;
    use std::io::Write;
    fn archive(files: &[(&str, &[u8])]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for &(name, data) in files {
            zip.start_file(name, zip::write::SimpleFileOptions::default())?;
            zip.write_all(data)?;
        }
        Ok(zip.finish()?.into_inner())
    }
    #[test]
    fn bounded_workbook() -> Result<(), Box<dyn std::error::Error>> {
        let sheet = br#"<worksheet><sheetData><row r="1"><c r="B1" t="str"><v>Net</v></c></row><row r="2"><c r="B2"><v>90071992547409.93</v></c></row></sheetData></worksheet>"#;
        let header = br#"<workbook><sheets><sheet name="Details"/></sheets></workbook>"#;
        let book = archive(&[
            ("xl/workbook.xml", header),
            ("xl/worksheets/sheet1.xml", sheet),
        ])?;
        let wrapped = archive(&[("report.xlsx", &book)])?;
        let run = |quota| {
            let request = WorkerRequest::ParseTabularBatch {
                format: WorkbookFormat::Zip,
                quota,
            };
            let schemas = std::path::Path::new("/schemas");
            crate::worker::dispatch_worker_request(request, &wrapped, schemas, &[])
        };
        let quota = SandboxQuota::default_spreadsheet();
        let (reply, body) = run(quota.clone());
        assert!(reply.ok, "{:?}", reply.detail);
        let rows: Vec<WorkbookSheet> = serde_json::from_slice(&body)?;
        assert_eq!(rows[0].name, "Details");
        assert_eq!(rows[0].columns[&1], "Net");
        let net = &rows[0].rows[0]["Net"];
        assert_eq!(parse_decimal_to_minor_i64(net)?, 9007199254740993);
        for cap in [8, book.len() as u64 + 1] {
            let (reply, body) = run(SandboxQuota {
                max_uncompressed_bytes: cap,
                ..quota.clone()
            });
            assert_eq!(
                reply.problem_code.as_deref(),
                Some("aifina.parser.tabular_bomb_rejected")
            );
            assert!(body.is_empty());
        }
        Ok(())
    }
}
