//! Thin (`~120 LOC`) `.xlsx` export wrapper over `rust_xlsxwriter =0.105.0` (`constant_memory` + `zmij`),
//! enforcing disk-backed `TMPDIR` (`statfs != tmpfs` on Linux), the `10^15 - 1` IEEE-754 mantissa
//! ceiling, and formula-injection escaping (`=`, `+`, `-`, `@`, `\t`, `\r`).

use std::path::Path;

use rust_xlsxwriter::{Format, Workbook};
use serde::{Deserialize, Serialize};

use crate::RenderError;

/// Exact IEEE-754 safe integer ceiling for Excel numeric cells (`10^15 - 1` minor units).
pub const MAX_SAFE_EXCEL_MINOR: i64 = 999_999_999_999_999;

/// Single cell value written to an `.xlsx` worksheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum XlsxCell {
    /// Blank cell.
    Empty,
    /// UTF-8 text cell (protected against leading `=+-@\t\r` formula injection).
    Text {
        /// Raw text content.
        value: String,
    },
    /// Signed integer minor units (`|minor| <= 10^15 - 1`), formatted as exact `0.00` currency.
    MoneyMinor {
        /// Signed minor kopecks.
        minor: i64,
    },
}

/// Escapes leading formula-triggering characters (`=`, `+`, `-`, `@`, `\t`, `\r`) to neutralize
/// CSV/Excel formula injection (DDE / `=SUM(...)` / `=HYPERLINK(...)`).
#[must_use]
pub fn sanitize_formula_text(input: &str) -> String {
    if matches!(
        input.as_bytes().first().copied(),
        Some(b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r')
    ) {
        format!("'{input}")
    } else {
        input.to_owned()
    }
}

/// Formats signed `i64` minor units as exact decimal string `"123.45"` (zero float arithmetic).
#[must_use]
pub fn format_minor_kopecks(minor: i64) -> String {
    let sign = if minor < 0 { "-" } else { "" };
    let abs = minor.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

/// Verifies on Linux that `dir` is disk-backed and NOT a RAM-backed `tmpfs` (`TMPFS_MAGIC = 0x01021994`),
/// preventing `rust_xlsxwriter` `constant_memory` temp files from consuming container RAM (`v2/05 §5.2`).
#[cfg(target_os = "linux")]
pub fn assert_disk_backed_tmpdir(dir: &Path) -> Result<(), RenderError> {
    const TMPFS_MAGIC: i64 = 0x0102_1994;
    let stat = rustix::fs::statfs(dir).map_err(|e| {
        RenderError::XlsxStreamIoFailed(format!("statfs failed on `{}`: {e}", dir.display()))
    })?;
    #[allow(clippy::useless_conversion)]
    if i64::from(stat.f_type) == TMPFS_MAGIC {
        return Err(RenderError::XlsxLimitExceeded(format!(
            "TMPDIR `{}` is mounted on tmpfs (RAM); constant_memory XLSX requires disk-backed TMPDIR",
            dir.display()
        )));
    }
    Ok(())
}

/// Non-Linux stub for disk-backed `TMPDIR` verification.
#[cfg(not(target_os = "linux"))]
pub fn assert_disk_backed_tmpdir(dir: &Path) -> Result<(), RenderError> {
    if !dir.is_dir() {
        return Err(RenderError::XlsxStreamIoFailed(format!(
            "TMPDIR `{}` does not exist",
            dir.display()
        )));
    }
    Ok(())
}

/// Renders rows into an `.xlsx` byte buffer using `rust_xlsxwriter` `constant_memory` mode,
/// enforcing `|minor| <= MAX_SAFE_EXCEL_MINOR` (`10^15 - 1`) and escaping formula injection.
pub fn write_xlsx_constant_memory(
    sheet_name: &str,
    headers: &[String],
    rows: &[Vec<XlsxCell>],
    temp_dir: Option<&Path>,
) -> Result<Vec<u8>, RenderError> {
    let mut bytes = Vec::new();
    write_xlsx_rows(
        sheet_name,
        headers,
        rows.iter().cloned(),
        temp_dir,
        &mut bytes,
    )?;
    Ok(bytes)
}

/// Write rows incrementally to a file or another sequential sink.
pub fn write_xlsx_rows(
    sheet_name: &str,
    headers: &[String],
    rows: impl IntoIterator<Item = Vec<XlsxCell>>,
    temp_dir: Option<&Path>,
    sink: impl std::io::Write + Send,
) -> Result<(), RenderError> {
    let mut wb = Workbook::new();
    if let Some(dir) = temp_dir {
        assert_disk_backed_tmpdir(dir)?;
        wb.set_tempdir(dir)
            .map_err(|e| RenderError::XlsxStreamIoFailed(format!("set_tempdir failed: {e}")))?;
    }
    let ws = wb
        .add_worksheet_with_constant_memory()
        .map_err(|e| RenderError::XlsxStreamIoFailed(e.to_string()))?;
    ws.set_name(sheet_name)
        .map_err(|e| RenderError::XlsxStreamIoFailed(e.to_string()))?;

    ws.set_freeze_panes(1, 0)
        .map_err(|e| RenderError::XlsxStreamIoFailed(e.to_string()))?;
    let bold = Format::new().set_bold();
    let money_fmt = Format::new().set_num_format("#,##0.00");

    for (col_idx, header) in headers.iter().enumerate() {
        let col = u16::try_from(col_idx)
            .map_err(|_| RenderError::XlsxLimitExceeded("column count exceeds u16".to_owned()))?;
        ws.write_string_with_format(0, col, sanitize_formula_text(header), &bold)
            .map_err(|e| RenderError::XlsxStreamIoFailed(e.to_string()))?;
    }

    for (row_offset, row) in rows.into_iter().enumerate() {
        let excel_row = u32::try_from(row_offset + 1)
            .map_err(|_| RenderError::XlsxLimitExceeded("row count exceeds u32".to_owned()))?;
        for (col_idx, cell) in row.iter().enumerate() {
            let col = u16::try_from(col_idx).map_err(|_| {
                RenderError::XlsxLimitExceeded("column count exceeds u16".to_owned())
            })?;
            match cell {
                XlsxCell::Empty => {}
                XlsxCell::Text { value } => {
                    ws.write_string(excel_row, col, sanitize_formula_text(value))
                        .map_err(|e| RenderError::XlsxStreamIoFailed(e.to_string()))?;
                }
                XlsxCell::MoneyMinor { minor } => {
                    if !(-MAX_SAFE_EXCEL_MINOR..=MAX_SAFE_EXCEL_MINOR).contains(minor) {
                        return Err(RenderError::XlsxLimitExceeded(format!(
                            "minor value {minor} exceeds Excel 10^15-1 safe mantissa ceiling"
                        )));
                    }
                    ws.write_with_format(
                        excel_row,
                        col,
                        rust_decimal::Decimal::new(*minor, 2),
                        &money_fmt,
                    )
                    .map_err(|e| RenderError::XlsxStreamIoFailed(e.to_string()))?;
                }
            }
        }
    }

    wb.save_to_writer(sink)
        .map_err(|e| RenderError::XlsxStreamIoFailed(e.to_string()))
}
