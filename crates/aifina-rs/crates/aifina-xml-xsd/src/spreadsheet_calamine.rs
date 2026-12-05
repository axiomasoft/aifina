//! Bounded spreadsheet parser (`.xlsx`, `.xls`, `.ods`) with Zip-bomb protection, pre-allocation
//! row/cell/bounding-span ceilings (`500_000` rows / `2_000_000` cells), merged-cell expansion,
//! and exact `rust_decimal` parsing straight from OOXML `<v>` text (zero `f64` mantissa loss).

use std::collections::BTreeMap;
use std::io::{BufReader, Cursor, Read};
use std::str::FromStr;

use calamine::{Data, Reader as CalamineReader, Xls, open_workbook_auto_from_rs};
use quick_xml::Reader as XmlReader;
use quick_xml::events::Event;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::XmlXsdError;
use crate::zip_bomb_guard::{ZipGuardPolicy, inspect_zip_archive};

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
fn is_zip_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[0] == 0x50 && bytes[1] == 0x4B && bytes[2] == 0x03 && bytes[3] == 0x04
}

fn decimal_to_cell_value(dec: Decimal) -> CellValue {
    let normalized = dec.normalize();
    let minor_units_i64 = normalized
        .checked_mul(Decimal::from(100))
        .filter(|scaled| scaled.fract().is_zero())
        .and_then(|scaled| i64::try_from(scaled).ok());
    CellValue::Decimal {
        decimal_str: normalized.to_string(),
        minor_units_i64,
    }
}

/// Parses an OOXML numeric `<v>` string directly into exact `rust_decimal::Decimal` WITHOUT
/// passing through IEEE-754 `f64`, preserving full 28-29 digit decimal mantissa precision.
fn parse_ooxml_numeric_exact(raw: &str) -> Result<CellValue, XmlXsdError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(CellValue::Empty);
    }
    let dec = if trimmed.contains('e') || trimmed.contains('E') {
        Decimal::from_scientific(trimmed).map_err(|err| {
            XmlXsdError::XmlMalformedOrEncoding(format!(
                "invalid scientific numeric cell '{trimmed}': {err}"
            ))
        })?
    } else {
        Decimal::from_str(trimmed).map_err(|err| {
            XmlXsdError::XmlMalformedOrEncoding(format!(
                "invalid decimal numeric cell '{trimmed}': {err}"
            ))
        })?
    };
    Ok(decimal_to_cell_value(dec))
}

/// Parses an A1-style OOXML cell reference (`A1`, `XFD1048576`) into 0-based `(row, col)`.
fn parse_cell_ref(cell_ref: &str) -> Result<(usize, usize), XmlXsdError> {
    let bytes = cell_ref.trim().as_bytes();
    let mut col: usize = 0;
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        let ch = bytes[i].to_ascii_uppercase();
        let digit = usize::from(ch - b'A') + 1;
        col = col
            .checked_mul(26)
            .and_then(|v| v.checked_add(digit))
            .ok_or_else(|| {
                XmlXsdError::ZipBombOrPathTraversal(format!(
                    "spreadsheet column coordinate overflow in '{cell_ref}'"
                ))
            })?;
        i += 1;
    }
    if i == 0 || i >= bytes.len() {
        return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
            "invalid OOXML cell coordinate '{cell_ref}'"
        )));
    }
    let row_1based: usize = cell_ref.trim()[i..].parse().map_err(|_| {
        XmlXsdError::XmlMalformedOrEncoding(format!("invalid OOXML row coordinate in '{cell_ref}'"))
    })?;
    if row_1based == 0 || col == 0 {
        return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
            "zero-based OOXML coordinate invalid in '{cell_ref}'"
        )));
    }
    Ok((row_1based - 1, col - 1))
}

/// 0-based inclusive rectangular coordinate range `((start_row, start_col), (end_row, end_col))`.
type CellCoordRange = ((usize, usize), (usize, usize));

/// Parses an A1 range (`A1:C10` or single cell `A1`) into inclusive 0-based `((r0, c0), (r1, c1))`.
fn parse_cell_range(range_ref: &str) -> Result<CellCoordRange, XmlXsdError> {
    if let Some((start_s, end_s)) = range_ref.split_once(':') {
        let s = parse_cell_ref(start_s)?;
        let e = parse_cell_ref(end_s)?;
        Ok(((s.0.min(e.0), s.1.min(e.1)), (s.0.max(e.0), s.1.max(e.1))))
    } else {
        let p = parse_cell_ref(range_ref)?;
        Ok((p, p))
    }
}

fn local_xml_name(raw: &[u8]) -> Result<String, XmlXsdError> {
    let s = std::str::from_utf8(raw).map_err(|e| {
        XmlXsdError::XmlMalformedOrEncoding(format!("invalid UTF-8 XML name in spreadsheet: {e}"))
    })?;
    Ok(s.rsplit_once(':').map_or(s, |(_, local)| local).to_owned())
}

fn read_zip_entry_text(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
) -> Result<Option<String>, XmlXsdError> {
    let Ok(mut entry) = archive.by_name(name) else {
        return Ok(None);
    };
    let mut text = String::new();
    entry.read_to_string(&mut text).map_err(|e| {
        XmlXsdError::XmlMalformedOrEncoding(format!("failed reading XLSX entry '{name}': {e}"))
    })?;
    Ok(Some(text))
}

fn normalize_ooxml_target(target: &str) -> String {
    let t = target.trim();
    if let Some(stripped) = t.strip_prefix('/') {
        stripped.to_owned()
    } else if t.starts_with("xl/") {
        t.to_owned()
    } else {
        format!("xl/{t}")
    }
}

/// Parses an OOXML `.xlsx` workbook directly via streaming `quick-xml` so:
/// 1. Row, populated-cell, and sparse bounding-span ceilings are enforced BEFORE allocating dense
///    structures (`status 30` immediately on sparse OOM bombs).
/// 2. Numeric `<v>` strings are converted directly to `rust_decimal::Decimal` with zero `f64`
///    rounding or mantissa loss.
fn parse_xlsx_streaming_exact(
    workbook_bytes: &[u8],
    options: &CalamineParseOptions,
    max_rows: usize,
    max_cells: usize,
) -> Result<ParsedSpreadsheet, XmlXsdError> {
    let mut archive = ZipArchive::new(Cursor::new(workbook_bytes)).map_err(|e| {
        XmlXsdError::ZipBombOrPathTraversal(format!("invalid XLSX ZIP container: {e}"))
    })?;

    // 1. Parse `xl/_rels/workbook.xml.rels` -> rId -> sheet entry path.
    let mut rel_targets: BTreeMap<String, String> = BTreeMap::new();
    if let Some(rels_xml) = read_zip_entry_text(&mut archive, "xl/_rels/workbook.xml.rels")? {
        let mut reader = XmlReader::from_str(&rels_xml);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(ref e) | Event::Empty(ref e)) => {
                    if local_xml_name(e.name().as_ref())? == "Relationship" {
                        let mut id = None;
                        let mut target = None;
                        for attr in e.attributes().flatten() {
                            let k = local_xml_name(attr.key.as_ref())?;
                            let v = attr.unescape_value().map_err(|err| {
                                XmlXsdError::XmlMalformedOrEncoding(format!(
                                    "malformed rels attribute: {err}"
                                ))
                            })?;
                            if k == "Id" {
                                id = Some(v.into_owned());
                            } else if k == "Target" {
                                target = Some(v.into_owned());
                            }
                        }
                        if let (Some(id_v), Some(t_v)) = (id, target) {
                            rel_targets.insert(id_v, normalize_ooxml_target(&t_v));
                        }
                    }
                }
                Ok(Event::DocType(_)) => {
                    return Err(XmlXsdError::XmlMalformedOrEncoding(
                        "DOCTYPE forbidden in XLSX workbook.xml.rels".to_owned(),
                    ));
                }
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(e) => {
                    return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                        "malformed XLSX rels XML: {e}"
                    )));
                }
            }
        }
    }

    // 2. Parse `xl/workbook.xml` -> list of `(sheet_name, target_zip_path)`.
    let wb_xml = read_zip_entry_text(&mut archive, "xl/workbook.xml")?.ok_or_else(|| {
        XmlXsdError::XmlMalformedOrEncoding("XLSX missing xl/workbook.xml".to_owned())
    })?;
    let mut sheet_entries: Vec<(String, String)> = Vec::new();
    {
        let mut reader = XmlReader::from_str(&wb_xml);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(ref e) | Event::Empty(ref e)) => {
                    if local_xml_name(e.name().as_ref())? == "sheet" {
                        let mut name = None;
                        let mut rid = None;
                        for attr in e.attributes().flatten() {
                            let k = local_xml_name(attr.key.as_ref())?;
                            let v = attr.unescape_value().map_err(|err| {
                                XmlXsdError::XmlMalformedOrEncoding(format!(
                                    "malformed workbook sheet attr: {err}"
                                ))
                            })?;
                            if k == "name" {
                                name = Some(v.into_owned());
                            } else if k == "id" {
                                rid = Some(v.into_owned());
                            }
                        }
                        if let Some(sheet_name) = name {
                            let idx = sheet_entries.len() + 1;
                            let path = rid
                                .and_then(|r| rel_targets.get(&r).cloned())
                                .unwrap_or_else(|| format!("xl/worksheets/sheet{idx}.xml"));
                            sheet_entries.push((sheet_name, path));
                        }
                    }
                }
                Ok(Event::DocType(_)) => {
                    return Err(XmlXsdError::XmlMalformedOrEncoding(
                        "DOCTYPE forbidden in XLSX workbook.xml".to_owned(),
                    ));
                }
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(e) => {
                    return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                        "malformed XLSX workbook.xml: {e}"
                    )));
                }
            }
        }
    }

    let selected_sheets: Vec<(String, String)> = match &options.sheet_name {
        Some(target_name) => {
            let found = sheet_entries
                .into_iter()
                .find(|(name, _)| name == target_name)
                .ok_or_else(|| {
                    XmlXsdError::XmlMalformedOrEncoding(format!(
                        "worksheet '{target_name}' not found in XLSX workbook"
                    ))
                })?;
            vec![found]
        }
        None => sheet_entries,
    };

    // 3. Stream `xl/sharedStrings.xml` if present (bounded by `max_cells`).
    let mut shared_strings: Vec<String> = Vec::new();
    if let Ok(ss_entry) = archive.by_name("xl/sharedStrings.xml") {
        let mut reader = XmlReader::from_reader(BufReader::new(ss_entry));
        let mut buf = Vec::new();
        let mut in_si = false;
        let mut in_t = false;
        let mut cur_str = String::new();
        loop {
            buf.clear();
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(ref e)) => {
                    let tag = local_xml_name(e.name().as_ref())?;
                    if tag == "si" {
                        in_si = true;
                        cur_str.clear();
                    } else if in_si && tag == "t" {
                        in_t = true;
                    }
                }
                Ok(Event::Text(ref t)) if in_si && in_t => {
                    let s = t.unescape().map_err(|e| {
                        XmlXsdError::XmlMalformedOrEncoding(format!(
                            "malformed sharedStrings text: {e}"
                        ))
                    })?;
                    cur_str.push_str(&s);
                }
                Ok(Event::End(ref e)) => {
                    let tag = local_xml_name(e.name().as_ref())?;
                    if tag == "t" {
                        in_t = false;
                    } else if tag == "si" {
                        in_si = false;
                        if shared_strings.len() >= max_cells.max(1) {
                            return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                                "XLSX sharedStrings table exceeded cell ceiling ({max_cells})"
                            )));
                        }
                        shared_strings.push(std::mem::take(&mut cur_str));
                    }
                }
                Ok(Event::DocType(_)) => {
                    return Err(XmlXsdError::XmlMalformedOrEncoding(
                        "DOCTYPE forbidden in XLSX sharedStrings.xml".to_owned(),
                    ));
                }
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(e) => {
                    return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                        "malformed XLSX sharedStrings.xml: {e}"
                    )));
                }
            }
        }
    }

    // 4. Stream each selected worksheet XML with strict pre-allocation row/cell/span enforcement.
    let mut cumulative_rows: usize = 0;
    let mut cumulative_rect_cells: usize = 0;
    let mut cumulative_populated_cells: usize = 0;
    let mut parsed_sheets = Vec::with_capacity(selected_sheets.len());

    for (sheet_name, zip_path) in selected_sheets {
        let entry = archive.by_name(&zip_path).map_err(|e| {
            XmlXsdError::XmlMalformedOrEncoding(format!(
                "missing worksheet entry '{zip_path}' for '{sheet_name}': {e}"
            ))
        })?;
        let mut reader = XmlReader::from_reader(BufReader::new(entry));
        let mut buf = Vec::new();

        let mut rows_map: BTreeMap<usize, BTreeMap<usize, CellValue>> = BTreeMap::new();
        let mut merged_regions: Vec<((usize, usize), (usize, usize))> = Vec::new();

        let mut min_row: Option<usize> = None;
        let mut max_row: Option<usize> = None;
        let mut min_col: Option<usize> = None;
        let mut max_col: Option<usize> = None;
        let mut sheet_populated_cells: usize = 0;

        let mut cur_row_idx: usize = 0;
        let mut next_auto_col: usize = 0;
        let mut in_cell = false;
        let mut cell_coord: (usize, usize) = (0, 0);
        let mut cell_type: String = String::new();
        let mut in_v = false;
        let mut in_is = false;
        let mut in_t = false;
        let mut cell_text_acc = String::new();

        loop {
            buf.clear();
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(ref e)) => {
                    let tag = local_xml_name(e.name().as_ref())?;
                    match tag.as_str() {
                        "dimension" => {
                            check_xlsx_dimension_attr(
                                e,
                                cumulative_rows,
                                cumulative_rect_cells,
                                max_rows,
                                max_cells,
                            )?;
                        }
                        "row" => {
                            let mut explicit_r = None;
                            for attr in e.attributes().flatten() {
                                if local_xml_name(attr.key.as_ref())? == "r" {
                                    let v = attr.unescape_value().map_err(|err| {
                                        XmlXsdError::XmlMalformedOrEncoding(format!(
                                            "malformed row r attr: {err}"
                                        ))
                                    })?;
                                    if let Ok(r1) = v.trim().parse::<usize>()
                                        && r1 > 0
                                    {
                                        explicit_r = Some(r1 - 1);
                                    }
                                }
                            }
                            cur_row_idx = explicit_r.unwrap_or(cur_row_idx);
                            next_auto_col = 0;
                        }
                        "c" => {
                            in_cell = true;
                            cell_type.clear();
                            cell_text_acc.clear();
                            in_v = false;
                            in_is = false;
                            in_t = false;
                            let mut explicit_coord = None;
                            for attr in e.attributes().flatten() {
                                let k = local_xml_name(attr.key.as_ref())?;
                                let v = attr.unescape_value().map_err(|err| {
                                    XmlXsdError::XmlMalformedOrEncoding(format!(
                                        "malformed cell attr: {err}"
                                    ))
                                })?;
                                if k == "r" {
                                    explicit_coord = Some(parse_cell_ref(&v)?);
                                } else if k == "t" {
                                    cell_type = v.into_owned();
                                }
                            }
                            cell_coord = explicit_coord.unwrap_or((cur_row_idx, next_auto_col));
                            next_auto_col = cell_coord.1.saturating_add(1);
                            update_and_check_span_bounds(
                                cell_coord,
                                &mut min_row,
                                &mut max_row,
                                &mut min_col,
                                &mut max_col,
                                cumulative_rows,
                                cumulative_rect_cells,
                                max_rows,
                                max_cells,
                            )?;
                        }
                        "v" if in_cell => {
                            in_v = true;
                            cell_text_acc.clear();
                        }
                        "is" if in_cell => {
                            in_is = true;
                            cell_text_acc.clear();
                        }
                        "t" if in_cell && in_is => {
                            in_t = true;
                        }
                        _ => {}
                    }
                }
                Ok(Event::Empty(ref e)) => {
                    let tag = local_xml_name(e.name().as_ref())?;
                    if tag == "dimension" {
                        check_xlsx_dimension_attr(
                            e,
                            cumulative_rows,
                            cumulative_rect_cells,
                            max_rows,
                            max_cells,
                        )?;
                    } else if tag == "mergeCell" {
                        for attr in e.attributes().flatten() {
                            if local_xml_name(attr.key.as_ref())? == "ref" {
                                let v = attr.unescape_value().map_err(|err| {
                                    XmlXsdError::XmlMalformedOrEncoding(format!(
                                        "malformed mergeCell ref: {err}"
                                    ))
                                })?;
                                let (s, end_pos) = parse_cell_range(&v)?;
                                let mh = end_pos.0.saturating_sub(s.0).saturating_add(1);
                                let mw = end_pos.1.saturating_sub(s.1).saturating_add(1);
                                if mh > max_rows || mh.saturating_mul(mw) > max_cells {
                                    return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                                        "XLSX mergeCell '{v}' exceeds spreadsheet row/cell ceilings"
                                    )));
                                }
                                merged_regions.push((s, end_pos));
                            }
                        }
                    } else if tag == "c" {
                        // Empty `<c r="..."/>` still occupies coordinate in sparse bounding check!
                        for attr in e.attributes().flatten() {
                            if local_xml_name(attr.key.as_ref())? == "r" {
                                let v = attr.unescape_value().map_err(|err| {
                                    XmlXsdError::XmlMalformedOrEncoding(format!(
                                        "malformed empty cell r attr: {err}"
                                    ))
                                })?;
                                let coord = parse_cell_ref(&v)?;
                                update_and_check_span_bounds(
                                    coord,
                                    &mut min_row,
                                    &mut max_row,
                                    &mut min_col,
                                    &mut max_col,
                                    cumulative_rows,
                                    cumulative_rect_cells,
                                    max_rows,
                                    max_cells,
                                )?;
                            }
                        }
                    }
                }
                Ok(Event::Text(ref t)) if in_cell && (in_v || (in_is && in_t)) => {
                    let text = t.unescape().map_err(|e| {
                        XmlXsdError::XmlMalformedOrEncoding(format!(
                            "malformed XLSX cell text: {e}"
                        ))
                    })?;
                    cell_text_acc.push_str(&text);
                }
                Ok(Event::End(ref e)) => {
                    let tag = local_xml_name(e.name().as_ref())?;
                    match tag.as_str() {
                        "v" => in_v = false,
                        "t" => in_t = false,
                        "is" => in_is = false,
                        "row" => {
                            cur_row_idx = cur_row_idx.saturating_add(1);
                        }
                        "c" if in_cell => {
                            in_cell = false;
                            let val = decode_ooxml_cell(
                                cell_type.as_str(),
                                &cell_text_acc,
                                &shared_strings,
                            )?;
                            if val != CellValue::Empty {
                                sheet_populated_cells = sheet_populated_cells.saturating_add(1);
                                if cumulative_populated_cells.saturating_add(sheet_populated_cells)
                                    > max_cells
                                {
                                    return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                                        "spreadsheet cell ceiling exceeded (> {max_cells})"
                                    )));
                                }
                                rows_map
                                    .entry(cell_coord.0)
                                    .or_default()
                                    .insert(cell_coord.1, val);
                            }
                        }
                        _ => {}
                    }
                }
                Ok(Event::DocType(_)) => {
                    return Err(XmlXsdError::XmlMalformedOrEncoding(
                        "DOCTYPE forbidden in XLSX worksheet".to_owned(),
                    ));
                }
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(e) => {
                    return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                        "malformed XLSX worksheet '{sheet_name}': {e}"
                    )));
                }
            }
        }

        // Propagate merged cell top-left values (strictly bounded by `max_rows` and `max_cells`).
        if options.expand_merged_cells {
            for (s, end_pos) in merged_regions {
                let top_left = rows_map.get(&s.0).and_then(|cols| cols.get(&s.1)).cloned();
                if let Some(val) = top_left
                    && val != CellValue::Empty
                {
                    for r in s.0..=end_pos.0 {
                        for c in s.1..=end_pos.1 {
                            if r == s.0 && c == s.1 {
                                continue;
                            }
                            update_and_check_span_bounds(
                                (r, c),
                                &mut min_row,
                                &mut max_row,
                                &mut min_col,
                                &mut max_col,
                                cumulative_rows,
                                cumulative_rect_cells,
                                max_rows,
                                max_cells,
                            )?;
                            let row_entry = rows_map.entry(r).or_default();
                            if let std::collections::btree_map::Entry::Vacant(e) =
                                row_entry.entry(c)
                            {
                                sheet_populated_cells = sheet_populated_cells.saturating_add(1);
                                if cumulative_populated_cells.saturating_add(sheet_populated_cells)
                                    > max_cells
                                {
                                    return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                                        "spreadsheet cell ceiling exceeded during merged-cell expansion (> {max_cells})"
                                    )));
                                }
                                e.insert(val.clone());
                            }
                        }
                    }
                }
            }
        }

        let (sheet_span_rows, sheet_rect_cells) = if let (Some(r0), Some(r1), Some(c0), Some(c1)) =
            (min_row, max_row, min_col, max_col)
        {
            let h = r1.saturating_sub(r0).saturating_add(1);
            let w = c1.saturating_sub(c0).saturating_add(1);
            (h, h.saturating_mul(w))
        } else {
            (0, 0)
        };

        cumulative_rows = cumulative_rows.saturating_add(sheet_span_rows);
        cumulative_rect_cells = cumulative_rect_cells.saturating_add(sheet_rect_cells);
        cumulative_populated_cells =
            cumulative_populated_cells.saturating_add(sheet_populated_cells);

        let mut rows = Vec::with_capacity(rows_map.len());
        for (row_index, cols) in rows_map {
            let cells = cols
                .into_iter()
                .map(|(col, value)| ParsedCell { col, value })
                .collect();
            rows.push(ParsedRow {
                sheet: sheet_name.clone(),
                row_index,
                cells,
            });
        }

        parsed_sheets.push(ParsedSheet {
            name: sheet_name,
            row_count: rows.len(),
            rows,
        });
    }

    Ok(ParsedSpreadsheet {
        total_rows: cumulative_rows,
        total_cells: cumulative_populated_cells,
        sheets: parsed_sheets,
    })
}

fn check_xlsx_dimension_attr(
    e: &quick_xml::events::BytesStart<'_>,
    cumulative_rows: usize,
    cumulative_rect_cells: usize,
    max_rows: usize,
    max_cells: usize,
) -> Result<(), XmlXsdError> {
    for attr in e.attributes().flatten() {
        if local_xml_name(attr.key.as_ref())? == "ref" {
            let val = attr.unescape_value().map_err(|err| {
                XmlXsdError::XmlMalformedOrEncoding(format!("malformed dimension ref: {err}"))
            })?;
            let (s, end_pos) = parse_cell_range(&val)?;
            let h = end_pos.0.saturating_sub(s.0).saturating_add(1);
            let w = end_pos.1.saturating_sub(s.1).saturating_add(1);
            if cumulative_rows.saturating_add(h) > max_rows {
                return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                    "XLSX worksheet dimension '{val}' row span {h} exceeds max_rows ({max_rows})"
                )));
            }
            let rect = h.saturating_mul(w);
            if cumulative_rect_cells.saturating_add(rect) > max_cells {
                return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                    "XLSX worksheet dimension '{val}' cell span {h}x{w}={rect} exceeds max_cells ({max_cells})"
                )));
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn update_and_check_span_bounds(
    coord: (usize, usize),
    min_row: &mut Option<usize>,
    max_row: &mut Option<usize>,
    min_col: &mut Option<usize>,
    max_col: &mut Option<usize>,
    cumulative_rows: usize,
    cumulative_rect_cells: usize,
    max_rows: usize,
    max_cells: usize,
) -> Result<(), XmlXsdError> {
    let r0 = min_row.map_or(coord.0, |v| v.min(coord.0));
    let r1 = max_row.map_or(coord.0, |v| v.max(coord.0));
    let c0 = min_col.map_or(coord.1, |v| v.min(coord.1));
    let c1 = max_col.map_or(coord.1, |v| v.max(coord.1));
    *min_row = Some(r0);
    *max_row = Some(r1);
    *min_col = Some(c0);
    *max_col = Some(c1);

    let span_rows = r1.saturating_sub(r0).saturating_add(1);
    let span_cols = c1.saturating_sub(c0).saturating_add(1);
    if cumulative_rows.saturating_add(span_rows) > max_rows {
        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
            "sparse spreadsheet row span exceeded: {} + {} > {}",
            cumulative_rows, span_rows, max_rows
        )));
    }
    let rect = span_rows.saturating_mul(span_cols);
    if cumulative_rect_cells.saturating_add(rect) > max_cells {
        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
            "sparse spreadsheet rectangular cell span exceeded: {} + {}x{} > {}",
            cumulative_rect_cells, span_rows, span_cols, max_cells
        )));
    }
    Ok(())
}

fn decode_ooxml_cell(
    cell_type: &str,
    raw_val: &str,
    shared_strings: &[String],
) -> Result<CellValue, XmlXsdError> {
    match cell_type {
        "s" => {
            let trimmed = raw_val.trim();
            if trimmed.is_empty() {
                return Ok(CellValue::Empty);
            }
            let idx: usize = trimmed.parse().map_err(|_| {
                XmlXsdError::XmlMalformedOrEncoding(format!(
                    "invalid XLSX shared string index '{trimmed}'"
                ))
            })?;
            let text = shared_strings.get(idx).cloned().ok_or_else(|| {
                XmlXsdError::XmlMalformedOrEncoding(format!(
                    "XLSX shared string index {idx} out of bounds"
                ))
            })?;
            Ok(CellValue::Text { value: text })
        }
        "inlineStr" | "str" | "d" => {
            if raw_val.is_empty() {
                Ok(CellValue::Empty)
            } else {
                Ok(CellValue::Text {
                    value: raw_val.to_owned(),
                })
            }
        }
        "b" => match raw_val.trim() {
            "1" | "true" | "TRUE" => Ok(CellValue::Bool { value: true }),
            "0" | "false" | "FALSE" => Ok(CellValue::Bool { value: false }),
            "" => Ok(CellValue::Empty),
            other => Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                "invalid XLSX boolean cell '{other}'"
            ))),
        },
        "e" => Ok(CellValue::Text {
            value: format!("#ERR:{raw_val}"),
        }),
        "" | "n" => parse_ooxml_numeric_exact(raw_val),
        _ => {
            if raw_val.is_empty() {
                Ok(CellValue::Empty)
            } else {
                Ok(CellValue::Text {
                    value: raw_val.to_owned(),
                })
            }
        }
    }
}

/// Pre-screens an ODS `content.xml` stream BEFORE calling `calamine` so huge `number-rows-repeated`
/// or sparse cell counts fail with `status 30` prior to rectangular allocation.
fn prescreen_ods_limits(
    workbook_bytes: &[u8],
    max_rows: usize,
    max_cells: usize,
) -> Result<(), XmlXsdError> {
    let mut archive = ZipArchive::new(Cursor::new(workbook_bytes)).map_err(|e| {
        XmlXsdError::ZipBombOrPathTraversal(format!("invalid ODS ZIP container: {e}"))
    })?;
    let Ok(entry) = archive.by_name("content.xml") else {
        return Ok(());
    };
    let mut reader = XmlReader::from_reader(BufReader::new(entry));
    let mut buf = Vec::new();
    let mut total_rows: usize = 0;
    let mut total_cells: usize = 0;
    let mut current_row_repeat: usize = 1;

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e) | Event::Empty(ref e)) => {
                let tag = local_xml_name(e.name().as_ref())?;
                if tag == "table-row" {
                    let mut rep = 1usize;
                    for attr in e.attributes().flatten() {
                        if local_xml_name(attr.key.as_ref())? == "number-rows-repeated"
                            && let Ok(v) = attr.unescape_value()
                            && let Ok(n) = v.trim().parse::<usize>()
                        {
                            rep = n.max(1);
                        }
                    }
                    current_row_repeat = rep;
                    total_rows = total_rows.saturating_add(rep);
                    if total_rows > max_rows {
                        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                            "ODS row ceiling exceeded before materialization (> {max_rows})"
                        )));
                    }
                } else if tag == "table-cell" || tag == "covered-table-cell" {
                    let mut rep = 1usize;
                    for attr in e.attributes().flatten() {
                        if local_xml_name(attr.key.as_ref())? == "number-columns-repeated"
                            && let Ok(v) = attr.unescape_value()
                            && let Ok(n) = v.trim().parse::<usize>()
                        {
                            rep = n.max(1);
                        }
                    }
                    total_cells =
                        total_cells.saturating_add(rep.saturating_mul(current_row_repeat));
                    if total_cells > max_cells {
                        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                            "ODS cell ceiling exceeded before materialization (> {max_cells})"
                        )));
                    }
                }
            }
            Ok(Event::DocType(_)) => {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "DOCTYPE forbidden in ODS content.xml".to_owned(),
                ));
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => {
                return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                    "malformed ODS content.xml: {e}"
                )));
            }
        }
    }
    Ok(())
}

/// Converts a `calamine::Data` cell (used for legacy `.xls` / `.ods` formats) into exact
/// `CellValue` using `rust_decimal` (zero float arithmetic).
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
            Ok(decimal_to_cell_value(dec))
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

/// Parses an `.xlsx`/`.xls`/`.ods` workbook in-memory with Zip-bomb pre-screening, pre-allocation
/// row/cell/span ceilings, merged-cell propagation, and exact `rust_decimal` number conversion
/// (zero `f64` mantissa loss for OOXML `.xlsx`).
pub fn parse_calamine_bytes(
    workbook_bytes: &[u8],
    options: &CalamineParseOptions,
) -> Result<ParsedSpreadsheet, XmlXsdError> {
    if workbook_bytes.is_empty() {
        return Err(XmlXsdError::InvalidInput(
            "empty spreadsheet payload".to_owned(),
        ));
    }

    let max_rows = options.max_rows.min(MAX_SPREADSHEET_ROWS);
    let max_cells = options.max_cells.min(MAX_SPREADSHEET_CELLS);

    if is_zip_magic(workbook_bytes) {
        let mut policy = ZipGuardPolicy::spreadsheet_strict();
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
                && let Some(regions) = xls.worksheet_merge_cells(&sheet_name)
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
