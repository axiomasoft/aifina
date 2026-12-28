//! Bounded spreadsheet parser (`.xlsx`, `.xls`, `.ods`) with Zip-bomb protection, pre-allocation
//! row/cell/bounding-span ceilings (`500_000` rows / `2_000_000` cells), merged-cell expansion,
//! and exact `rust_decimal` parsing straight from OOXML `<v>` text (zero `f64` mantissa loss).

#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
mod decimal;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use decimal::decimal_to_cell_value;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use decimal::parse_ooxml_numeric_exact;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
mod xlsx_cells;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use xlsx_cells::local_xml_name;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use xlsx_cells::normalize_ooxml_target;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use xlsx_cells::parse_cell_range;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use xlsx_cells::parse_cell_ref;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use xlsx_cells::read_zip_entry_text;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
mod workbook;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
mod xlsx;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use xlsx::parse_xlsx_streaming_exact;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
mod worksheet_limits;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use worksheet_limits::check_xlsx_dimension_attr;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use worksheet_limits::decode_ooxml_cell;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use worksheet_limits::update_and_check_span_bounds;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
mod ods_limits;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use ods_limits::prescreen_ods_limits;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
mod cell;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use cell::convert_cell;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
mod cfb;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use cfb::extract_ole2_workbook_stream;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use cfb::is_ole2_magic;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use cfb::is_raw_biff_magic;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use cfb::read_u16_le;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use cfb::read_u32_le;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
mod biff;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use biff::prescreen_xls_limits;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
mod xlsb;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use xlsb::prescreen_xlsb_limits;
#[cfg(not(feature = "legacy-spreadsheet-reader"))]
mod sdk_adapter;

#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use std::collections::BTreeMap;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use std::io::{BufReader, Cursor, Read};
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use std::str::FromStr;

#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use calamine::{Data, Reader as CalamineReader, Xls, open_workbook_auto_from_rs};
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use quick_xml::Reader as XmlReader;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use quick_xml::events::Event;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use zip::ZipArchive;

use crate::XmlXsdError;
use crate::zip_bomb_guard::ZipGuardPolicy;
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
use crate::zip_bomb_guard::inspect_zip_archive;

/// Maximum total rows parsed across a workbook (`500 000`).
pub const MAX_SPREADSHEET_ROWS: usize = 500_000;
/// Maximum total cells (populated or rectangular span) allowed across a workbook (`2 000 000`).
pub const MAX_SPREADSHEET_CELLS: usize = 2_000_000;

/// Options controlling spreadsheet parsing (`aifina_rs_parse_calamine_sheet`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CalamineParseOptions {
    /// Optional single sheet name to parse; parses all sheets when `None`.
    pub sheet_name: Option<String>,
    /// Maximum total rows allowed (clamped to `MAX_SPREADSHEET_ROWS`).
    pub max_rows: usize,
    /// Maximum total cells allowed (clamped to `MAX_SPREADSHEET_CELLS`).
    pub max_cells: usize,
    /// Expand merged cell ranges (`merge_cells`) by propagating the top-left cell value.
    pub expand_merged_cells: bool,
    /// Reject VBA macro binaries inside ZIP-based workbooks (`true` by default).
    pub forbid_macros: bool,
}

impl Default for CalamineParseOptions {
    fn default() -> Self {
        Self {
            sheet_name: None,
            max_rows: MAX_SPREADSHEET_ROWS,
            max_cells: MAX_SPREADSHEET_CELLS,
            expand_merged_cells: true,
            forbid_macros: true,
        }
    }
}

/// Exact representation of a parsed spreadsheet cell without floating-point values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CellValue {
    /// Blank cell.
    Empty,
    /// Text string cell.
    Text {
        /// Exact UTF-8 string value.
        value: String,
    },
    /// Exact integer cell.
    Int {
        /// Exact 64-bit integer value.
        value: i64,
    },
    /// Exact decimal cell parsed via `rust_decimal` (zero `f64` rounding for XLSX).
    Decimal {
        /// Canonical decimal string without precision drift.
        decimal_str: String,
        /// Exact `i64` minor units (`× 100`) when scale <= 2 and in `i64` range.
        minor_units_i64: Option<i64>,
    },
    /// Boolean cell.
    Bool {
        /// Boolean value.
        value: bool,
    },
}

/// A single parsed cell with 0-based column index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedCell {
    /// 0-based column index.
    pub col: usize,
    /// Typed exact cell value.
    pub value: CellValue,
}

/// A single parsed row inside a worksheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedRow {
    /// Sheet name.
    pub sheet: String,
    /// 0-based row index.
    pub row_index: usize,
    /// Cells present in this row.
    pub cells: Vec<ParsedCell>,
}

/// A single parsed worksheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedSheet {
    /// Worksheet name.
    pub name: String,
    /// Number of rows materialized.
    pub row_count: usize,
    /// Materialized rows.
    pub rows: Vec<ParsedRow>,
}

/// Complete bounded parse result for a workbook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedSpreadsheet {
    /// Total rows parsed across all selected sheets.
    pub total_rows: usize,
    /// Total cells parsed across all selected sheets.
    pub total_cells: usize,
    /// Parsed worksheets.
    pub sheets: Vec<ParsedSheet>,
}

/// Checks if raw bytes start with a ZIP local-file header (`PK\x03\x04`).
#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
fn is_zip_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[0] == 0x50 && bytes[1] == 0x4B && bytes[2] == 0x03 && bytes[3] == 0x04
}

/// Parses an `.xlsx`/`.xls`/`.ods` workbook in-memory with Zip-bomb pre-screening, pre-allocation
/// row/cell/span ceilings, merged-cell propagation, and exact `rust_decimal` number conversion
/// (zero `f64` mantissa loss for OOXML `.xlsx`).
pub fn parse_calamine_bytes(
    workbook_bytes: &[u8],
    options: &CalamineParseOptions,
) -> Result<ParsedSpreadsheet, XmlXsdError> {
    parse_calamine_bounded(
        workbook_bytes,
        options,
        ZipGuardPolicy::spreadsheet_strict(),
    )
}

/// Apply the worker's stricter streaming quotas before materializing any worksheet.
///
/// By default this delegates to `erp_sdk_xml_xsd::spreadsheet_calamine::parse_calamine_bounded`.
/// Enable Cargo feature `legacy-spreadsheet-reader` to roll back to the product adapter without
/// changing the public contract.
pub fn parse_calamine_bounded(
    workbook_bytes: &[u8],
    options: &CalamineParseOptions,
    policy: ZipGuardPolicy,
) -> Result<ParsedSpreadsheet, XmlXsdError> {
    #[cfg(feature = "legacy-spreadsheet-reader")]
    {
        parse_calamine_bounded_legacy(workbook_bytes, options, policy)
    }
    #[cfg(not(feature = "legacy-spreadsheet-reader"))]
    {
        sdk_adapter::parse_calamine_bounded_sdk(workbook_bytes, options, policy)
    }
}

#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
pub(crate) fn parse_calamine_bounded_legacy(
    workbook_bytes: &[u8],
    options: &CalamineParseOptions,
    mut policy: ZipGuardPolicy,
) -> Result<ParsedSpreadsheet, XmlXsdError> {
    if workbook_bytes.len() as u64 > policy.max_unpacked_bytes {
        return Err(XmlXsdError::InvalidInput(
            "spreadsheet exceeds input byte ceiling".into(),
        ));
    }
    if workbook_bytes.is_empty() {
        return Err(XmlXsdError::InvalidInput(
            "empty spreadsheet payload".to_owned(),
        ));
    }

    let max_rows = options.max_rows.min(MAX_SPREADSHEET_ROWS);
    let max_cells = options.max_cells.min(MAX_SPREADSHEET_CELLS);

    if is_zip_magic(workbook_bytes) {
        policy.forbid_macros = options.forbid_macros;
        let summary = inspect_zip_archive(workbook_bytes, &policy)?;

        // Direct streaming exact parser for OOXML `.xlsx` (Major 10 & Major 11).
        if summary.entries.iter().any(|e| e.name == "xl/workbook.xml") {
            return parse_xlsx_streaming_exact(workbook_bytes, options, max_rows, max_cells);
        }

        // Pre-screen `.ods` content.xml BEFORE calamine materializes dense ranges.
        if summary.entries.iter().any(|e| e.name == "content.xml") {
            prescreen_ods_limits(workbook_bytes, max_rows, max_cells)?;
        }

        // Pre-screen `.xlsb` BIFF12 worksheets BEFORE calamine materializes dense ranges.
        if summary.entries.iter().any(|e| e.name == "xl/workbook.bin") {
            prescreen_xlsb_limits(workbook_bytes, max_rows, max_cells)?;
        }
    } else {
        // Pre-screen binary `.xls` (OLE2/CFB + BIFF5/BIFF8) BEFORE calamine materializes dense ranges!
        prescreen_xls_limits(workbook_bytes, options, max_rows, max_cells)?;
    }

    let mut workbook = open_workbook_auto_from_rs(Cursor::new(workbook_bytes)).map_err(|err| {
        XmlXsdError::XmlMalformedOrEncoding(format!("failed to open spreadsheet workbook: {err}"))
    })?;

    let target_sheets: Vec<String> = match &options.sheet_name {
        Some(name) => vec![name.clone()],
        None => workbook.sheet_names().to_vec(),
    };

    let mut total_rows: usize = 0;
    let mut total_rect_cells: usize = 0;
    let mut total_cells: usize = 0;
    let mut parsed_sheets = Vec::with_capacity(target_sheets.len());

    for sheet_name in target_sheets {
        let range = workbook.worksheet_range(&sheet_name).map_err(|err| {
            XmlXsdError::XmlMalformedOrEncoding(format!(
                "failed to read worksheet '{sheet_name}': {err}"
            ))
        })?;

        let (height, width) = range.get_size();
        if total_rows.saturating_add(height) > max_rows {
            return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                "spreadsheet row ceiling exceeded: {} + {} > {}",
                total_rows, height, max_rows
            )));
        }
        let rect_cells = height.saturating_mul(width);
        if total_rect_cells.saturating_add(rect_cells) > max_cells {
            return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                "spreadsheet rectangular cell ceiling exceeded: {} + {}x{} > {}",
                total_rect_cells, height, width, max_cells
            )));
        }
        total_rect_cells = total_rect_cells.saturating_add(rect_cells);

        let merged_regions: Vec<((u32, u32), (u32, u32))> = if options.expand_merged_cells {
            if let Ok(xls) = Xls::new(Cursor::new(workbook_bytes))
                && let Ok(regions) = xls.merge_cells_by_sheet_name(&sheet_name)
            {
                regions.into_iter().map(|d| (d.start, d.end)).collect()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        let start_pos = range.start().unwrap_or((0, 0));
        let mut rows = Vec::with_capacity(height);

        for r_off in 0..height {
            total_rows = total_rows.saturating_add(1);
            if total_rows > max_rows {
                return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                    "spreadsheet row ceiling exceeded (> {max_rows})"
                )));
            }

            let abs_row = start_pos
                .0
                .saturating_add(u32::try_from(r_off).unwrap_or(u32::MAX));
            let mut parsed_cells = Vec::new();

            for c_off in 0..width {
                let abs_col = start_pos
                    .1
                    .saturating_add(u32::try_from(c_off).unwrap_or(u32::MAX));
                let raw_val = range.get((r_off, c_off)).unwrap_or(&Data::Empty);

                let effective_val = if matches!(raw_val, Data::Empty) && !merged_regions.is_empty()
                {
                    merged_regions
                        .iter()
                        .find(|&&(s, e)| {
                            abs_row >= s.0 && abs_row <= e.0 && abs_col >= s.1 && abs_col <= e.1
                        })
                        .and_then(|&(s, _)| range.get_value(s))
                        .unwrap_or(&Data::Empty)
                } else {
                    raw_val
                };

                let converted = convert_cell(effective_val)?;
                if converted != CellValue::Empty {
                    total_cells = total_cells.saturating_add(1);
                    if total_cells > max_cells {
                        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                            "spreadsheet cell ceiling exceeded (> {max_cells})"
                        )));
                    }
                    parsed_cells.push(ParsedCell {
                        col: usize::try_from(abs_col).unwrap_or(c_off),
                        value: converted,
                    });
                }
            }

            rows.push(ParsedRow {
                sheet: sheet_name.clone(),
                row_index: usize::try_from(abs_row).unwrap_or(r_off),
                cells: parsed_cells,
            });
        }

        parsed_sheets.push(ParsedSheet {
            name: sheet_name,
            row_count: rows.len(),
            rows,
        });
    }

    Ok(ParsedSpreadsheet {
        total_rows,
        total_cells,
        sheets: parsed_sheets,
    })
}

/// Parses a spreadsheet workbook and serializes every row as canonical RFC 8785 JCS NDJSON lines.
pub fn parse_calamine_to_ndjson(
    workbook_bytes: &[u8],
    options: &CalamineParseOptions,
) -> Result<String, XmlXsdError> {
    #[cfg(feature = "legacy-spreadsheet-reader")]
    {
        parse_calamine_to_ndjson_legacy(workbook_bytes, options)
    }
    #[cfg(not(feature = "legacy-spreadsheet-reader"))]
    {
        sdk_adapter::parse_calamine_to_ndjson_sdk(workbook_bytes, options)
    }
}

#[cfg(any(test, feature = "legacy-spreadsheet-reader"))]
pub(crate) fn parse_calamine_to_ndjson_legacy(
    workbook_bytes: &[u8],
    options: &CalamineParseOptions,
) -> Result<String, XmlXsdError> {
    let parsed = parse_calamine_bounded_legacy(
        workbook_bytes,
        options,
        ZipGuardPolicy::spreadsheet_strict(),
    )?;
    let mut out = String::new();
    for sheet in &parsed.sheets {
        for row in &sheet.rows {
            let line = aifina_core::canonicalize_jcs_string(row).map_err(|err| {
                XmlXsdError::InvalidInput(format!("failed to serialize row as JCS NDJSON: {err}"))
            })?;
            out.push_str(&line);
            out.push('\n');
        }
    }
    Ok(out)
}

#[cfg(all(test, not(feature = "legacy-spreadsheet-reader")))]
mod sdk_parity_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use super::{biff::prescreen_biff_stream, decimal::canonicalize_decimal_literal};

    fn push_biff_rec(buf: &mut Vec<u8>, rec_id: u16, payload: &[u8]) {
        buf.extend_from_slice(&rec_id.to_le_bytes());
        buf.extend_from_slice(&(u16::try_from(payload.len()).unwrap_or(0)).to_le_bytes());
        buf.extend_from_slice(payload);
    }

    #[test]
    fn canonicalize_decimal_rejects_i64_min_exponent_without_panic() -> Result<(), String> {
        let literal = format!("1e{}", i64::MIN);
        let err = canonicalize_decimal_literal(&literal)
            .err()
            .ok_or_else(|| {
                "i64::MIN exponent must return import error rather than panic".to_owned()
            })?;
        assert!(matches!(err, XmlXsdError::XmlMalformedOrEncoding(_)));
        Ok(())
    }

    #[test]
    fn prescreen_biff_checks_dimensions_for_all_bound_sheet_types() -> Result<(), String> {
        for sheet_type in [0x00u8, 0x01u8, 0x02u8, 0x06u8] {
            let mut biff = Vec::new();
            // Workbook globals BOF (0x0809, BIFF8)
            push_biff_rec(&mut biff, 0x0809, &[0x00, 0x06, 0x05, 0x00, 0, 0, 0, 0]);
            // Placeholder BoundSheet8 (0x0085): 4-byte offset + 1-byte vis + 1-byte sheet_type + short name "S"
            let bs_offset_pos = biff.len() + 4;
            push_biff_rec(
                &mut biff,
                0x0085,
                &[0, 0, 0, 0, 0x00, sheet_type, 0x01, 0x00, b'S'],
            );
            // Globals EOF (0x000A)
            push_biff_rec(&mut biff, 0x000A, &[]);

            // Patch BoundSheet lbPlyPos to the sheet substream offset.
            let sheet_start = u32::try_from(biff.len()).unwrap_or(0);
            biff[bs_offset_pos..bs_offset_pos + 4].copy_from_slice(&sheet_start.to_le_bytes());

            // Sheet substream BOF + oversized DIMENSIONS (60_000 rows x 100 cols = 6_000_000 cells) + EOF
            push_biff_rec(&mut biff, 0x0809, &[0x00, 0x06, 0x10, 0x00, 0, 0, 0, 0]);
            let mut dim = [0u8; 14];
            dim[0..4].copy_from_slice(&0u32.to_le_bytes());
            dim[4..8].copy_from_slice(&60_000u32.to_le_bytes());
            dim[8..10].copy_from_slice(&0u16.to_le_bytes());
            dim[10..12].copy_from_slice(&100u16.to_le_bytes());
            push_biff_rec(&mut biff, 0x0200, &dim);
            push_biff_rec(&mut biff, 0x000A, &[]);

            let err = prescreen_biff_stream(&biff, 1_000, 10_000)
                .err()
                .ok_or_else(|| {
                    "oversized DIMENSIONS must be rejected for every BoundSheet type".to_owned()
                })?;
            assert!(
                matches!(err, XmlXsdError::ZipBombOrPathTraversal(_)),
                "sheet_type=0x{sheet_type:02x} returned unexpected error: {err:?}"
            );
        }
        Ok(())
    }
}
