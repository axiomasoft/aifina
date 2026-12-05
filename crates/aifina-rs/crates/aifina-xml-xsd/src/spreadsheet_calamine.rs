//! Bounded `calamine = "=0.26.1"` spreadsheet parser (`.xlsx`, `.xls`, `.ods`) with Zip-bomb
//! protection, merged-cell expansion, row/cell ceilings (`500_000` rows / `2_000_000` cells), and
//! exact `rust_decimal` numeric conversion (zero float arithmetic).

use std::io::Cursor;

use calamine::{Data, Reader, Xls, Xlsx, open_workbook_auto_from_rs};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::XmlXsdError;
use crate::zip_bomb_guard::{ZipGuardPolicy, inspect_zip_archive};

/// Maximum total rows parsed across a workbook (`500 000`).
pub const MAX_SPREADSHEET_ROWS: usize = 500_000;
/// Maximum total non-empty/materialized cells parsed across a workbook (`2 000 000`).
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
    /// Exact decimal cell converted via `rust_decimal`.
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
fn is_zip_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[0] == 0x50 && bytes[1] == 0x4B && bytes[2] == 0x03 && bytes[3] == 0x04
}

/// Converts a `calamine::Data` cell into exact `CellValue` using `rust_decimal` (zero float
/// arithmetic).
fn convert_cell(cell: &Data) -> Result<CellValue, XmlXsdError> {
    match cell {
        Data::Empty => Ok(CellValue::Empty),
        Data::String(s) => Ok(CellValue::Text { value: s.clone() }),
        Data::Int(v) => Ok(CellValue::Int { value: *v }),
        Data::Bool(b) => Ok(CellValue::Bool { value: *b }),
        Data::Float(f) => {
            if !f.is_finite() {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "non-finite numeric cell in spreadsheet".to_owned(),
                ));
            }
            let dec = Decimal::try_from(*f).map_err(|err| {
                XmlXsdError::XmlMalformedOrEncoding(format!(
                    "failed to convert numeric cell to Decimal: {err}"
                ))
            })?;
            let normalized = dec.normalize();
            let minor_units_i64 = normalized
                .checked_mul(Decimal::from(100))
                .filter(|scaled| scaled.fract().is_zero())
                .and_then(|scaled| i64::try_from(scaled).ok());
            Ok(CellValue::Decimal {
                decimal_str: normalized.to_string(),
                minor_units_i64,
            })
        }
        Data::DateTime(dt) => {
            let f = dt.as_f64();
            if !f.is_finite() {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "non-finite datetime serial in spreadsheet".to_owned(),
                ));
            }
            let dec = Decimal::try_from(f).map_err(|err| {
                XmlXsdError::XmlMalformedOrEncoding(format!(
                    "failed to convert datetime serial to Decimal: {err}"
                ))
            })?;
            Ok(CellValue::Decimal {
                decimal_str: dec.normalize().to_string(),
                minor_units_i64: None,
            })
        }
        Data::DateTimeIso(s) | Data::DurationIso(s) => Ok(CellValue::Text { value: s.clone() }),
        Data::Error(e) => Ok(CellValue::Text {
            value: format!("#ERR:{e:?}"),
        }),
    }
}

/// Extracts merged-cell rectangles `(start_row, start_col, end_row, end_col)` when supported by
/// the workbook format (`.xlsx` or `.xls`).
fn collect_merged_regions(
    workbook_bytes: &[u8],
    sheet_name: &str,
) -> Vec<((u32, u32), (u32, u32))> {
    if is_zip_magic(workbook_bytes) {
        if let Ok(mut xlsx) = Xlsx::new(Cursor::new(workbook_bytes))
            && xlsx.load_merged_regions().is_ok()
        {
            return xlsx
                .merged_regions_by_sheet(sheet_name)
                .into_iter()
                .map(|(_, _, dims)| (dims.start, dims.end))
                .collect();
        }
    } else if let Ok(xls) = Xls::new(Cursor::new(workbook_bytes))
        && let Some(regions) = xls.worksheet_merge_cells(sheet_name)
    {
        return regions.into_iter().map(|d| (d.start, d.end)).collect();
    }
    Vec::new()
}

/// Parses an `.xlsx`/`.xls`/`.ods` workbook in-memory with Zip-bomb pre-screening, row/cell
/// ceilings, merged-cell propagation, and exact `rust_decimal` number conversion.
pub fn parse_calamine_bytes(
    workbook_bytes: &[u8],
    options: &CalamineParseOptions,
) -> Result<ParsedSpreadsheet, XmlXsdError> {
    if workbook_bytes.is_empty() {
        return Err(XmlXsdError::InvalidInput(
            "empty spreadsheet payload".to_owned(),
        ));
    }

    if is_zip_magic(workbook_bytes) {
        let mut policy = ZipGuardPolicy::spreadsheet_strict();
        policy.forbid_macros = options.forbid_macros;
        inspect_zip_archive(workbook_bytes, &policy)?;
    }

    let max_rows = options.max_rows.min(MAX_SPREADSHEET_ROWS);
    let max_cells = options.max_cells.min(MAX_SPREADSHEET_CELLS);

    let mut workbook = open_workbook_auto_from_rs(Cursor::new(workbook_bytes)).map_err(|err| {
        XmlXsdError::XmlMalformedOrEncoding(format!("failed to open spreadsheet workbook: {err}"))
    })?;

    let target_sheets: Vec<String> = match &options.sheet_name {
        Some(name) => vec![name.clone()],
        None => workbook.sheet_names().to_vec(),
    };

    let mut total_rows: usize = 0;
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

        let merged_regions = if options.expand_merged_cells {
            collect_merged_regions(workbook_bytes, &sheet_name)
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
    let parsed = parse_calamine_bytes(workbook_bytes, options)?;
    let mut out = String::new();
    for sheet in &parsed.sheets {
        for row in &sheet.rows {
            let line = serde_jcs::to_string(row).map_err(|err| {
                XmlXsdError::InvalidInput(format!("failed to serialize row as JCS NDJSON: {err}"))
            })?;
            out.push_str(&line);
            out.push('\n');
        }
    }
    Ok(out)
}
