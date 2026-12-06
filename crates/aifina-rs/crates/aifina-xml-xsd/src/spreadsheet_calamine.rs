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

/// Maximum canonical decimal string length allowed when expanding exact scientific/high-precision
/// literals without rounding (`256` characters — prevents scientific-notation memory DoS).
const MAX_EXACT_DECIMAL_CHARS: usize = 256;

/// Canonicalizes a decimal or scientific numeric literal into an exact non-scientific decimal
/// string using pure integer/string manipulation (zero float arithmetic, zero silent rounding).
fn canonicalize_decimal_literal(raw: &str) -> Result<String, XmlXsdError> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(XmlXsdError::XmlMalformedOrEncoding(
            "empty numeric literal".to_owned(),
        ));
    }
    let (negative, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };

    let (mantissa, exp): (&str, i64) = if let Some(e_idx) = rest.find(['e', 'E']) {
        let m = &rest[..e_idx];
        let exp_str = &rest[e_idx + 1..];
        if exp_str.is_empty() {
            return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                "invalid scientific numeric cell '{s}': empty exponent"
            )));
        }
        let parsed_exp: i64 = exp_str.parse().map_err(|err| {
            XmlXsdError::XmlMalformedOrEncoding(format!(
                "invalid scientific exponent in numeric cell '{s}': {err}"
            ))
        })?;
        if parsed_exp.unsigned_abs() > 1_000 {
            return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                "numeric cell '{s}' exponent exceeds exact decimal precision bounds without rounding"
            )));
        }
        (m, parsed_exp)
    } else {
        (rest, 0)
    };

    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => {
            if f.contains('.') {
                return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                    "invalid decimal numeric cell '{s}': multiple decimal points"
                )));
            }
            (i, f)
        }
        None => (mantissa, ""),
    };

    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
            "invalid decimal numeric cell '{s}'"
        )));
    }

    let mut digits = String::with_capacity(int_part.len() + frac_part.len());
    digits.push_str(int_part);
    digits.push_str(frac_part);

    let mut point_pos = i64::try_from(int_part.len())
        .map_err(|_| {
            XmlXsdError::XmlMalformedOrEncoding("numeric literal length overflow".to_owned())
        })?
        .saturating_add(exp);

    let leading_zeros = digits.bytes().take_while(|&b| b == b'0').count();
    if leading_zeros == digits.len() {
        return Ok("0".to_owned());
    }
    let mut sig = digits[leading_zeros..].to_owned();
    point_pos = point_pos.saturating_sub(i64::try_from(leading_zeros).unwrap_or(i64::MAX));

    // Strip trailing fractional zeros (never strip integer zeros before the decimal point).
    while i64::try_from(sig.len()).unwrap_or(i64::MAX) > point_pos && sig.ends_with('0') {
        let _ = sig.pop();
    }

    let sign_len = usize::from(negative);
    let rendered_len = if point_pos <= 0 {
        let leading_frac_zeros = usize::try_from(point_pos.unsigned_abs()).unwrap_or(usize::MAX);
        sign_len
            .saturating_add(2)
            .saturating_add(leading_frac_zeros)
            .saturating_add(sig.len())
    } else {
        let p_usize = usize::try_from(point_pos).unwrap_or(usize::MAX);
        if p_usize >= sig.len() {
            sign_len.saturating_add(p_usize)
        } else {
            sign_len.saturating_add(sig.len()).saturating_add(1)
        }
    };
    if rendered_len > MAX_EXACT_DECIMAL_CHARS {
        return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
            "numeric cell '{s}' exceeds exact decimal representation ceiling ({MAX_EXACT_DECIMAL_CHARS} chars) without rounding"
        )));
    }

    let mut out = String::with_capacity(rendered_len);
    if negative {
        out.push('-');
    }
    if point_pos <= 0 {
        out.push_str("0.");
        let zeros = usize::try_from(point_pos.unsigned_abs()).unwrap_or(0);
        for _ in 0..zeros {
            out.push('0');
        }
        out.push_str(&sig);
    } else {
        let p_usize = usize::try_from(point_pos).unwrap_or(sig.len());
        if p_usize >= sig.len() {
            out.push_str(&sig);
            for _ in 0..(p_usize - sig.len()) {
                out.push('0');
            }
        } else {
            out.push_str(&sig[..p_usize]);
            out.push('.');
            out.push_str(&sig[p_usize..]);
        }
    }
    Ok(out)
}

/// Parses an OOXML numeric `<v>` string into exact `CellValue::Decimal` WITHOUT passing through
/// IEEE-754 `f64` AND WITHOUT silent `rust_decimal::Decimal` rounding on long fractional mantissas.
///
/// Numbers representable losslessly in `Decimal` are verified by exact round-trip comparison and
/// populate `minor_units_i64` when `scale <= 2` and within `i64`. Numbers with longer fractional
/// mantissas (> 28 digits) preserve their exact canonical decimal representation verbatim with
/// `minor_units_i64: None` instead of returning a silently rounded value.
fn parse_ooxml_numeric_exact(raw: &str) -> Result<CellValue, XmlXsdError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(CellValue::Empty);
    }
    let exact_canonical = canonicalize_decimal_literal(trimmed)?;
    if let Ok(dec) = Decimal::from_str(&exact_canonical) {
        let normalized = dec.normalize();
        if normalized.to_string() == exact_canonical {
            return Ok(decimal_to_cell_value(normalized));
        }
    }
    // Decimal overflowed or silently rounded excess fractional digits -> preserve exact original!
    Ok(CellValue::Decimal {
        decimal_str: exact_canonical,
        minor_units_i64: None,
    })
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
                            let v = attr
                                .normalized_value(quick_xml::XmlVersion::default())
                                .map_err(|err| {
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
                            let v = attr
                                .normalized_value(quick_xml::XmlVersion::default())
                                .map_err(|err| {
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
                    let raw_s = t.xml10_content().map_err(|e| {
                        XmlXsdError::XmlMalformedOrEncoding(format!(
                            "malformed sharedStrings text: {e}"
                        ))
                    })?;
                    let s = quick_xml::escape::unescape(&raw_s).map_err(|e| {
                        XmlXsdError::XmlMalformedOrEncoding(format!(
                            "malformed sharedStrings entity: {e}"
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
                                    let v = attr
                                        .normalized_value(quick_xml::XmlVersion::default())
                                        .map_err(|err| {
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
                                let v = attr
                                    .normalized_value(quick_xml::XmlVersion::default())
                                    .map_err(|err| {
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
                                let v = attr
                                    .normalized_value(quick_xml::XmlVersion::default())
                                    .map_err(|err| {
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
                                let v = attr
                                    .normalized_value(quick_xml::XmlVersion::default())
                                    .map_err(|err| {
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
                    let raw_text = t.xml10_content().map_err(|e| {
                        XmlXsdError::XmlMalformedOrEncoding(format!(
                            "malformed XLSX cell text: {e}"
                        ))
                    })?;
                    let text = quick_xml::escape::unescape(&raw_text).map_err(|e| {
                        XmlXsdError::XmlMalformedOrEncoding(format!(
                            "malformed XLSX cell entity: {e}"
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
            let val = attr
                .normalized_value(quick_xml::XmlVersion::default())
                .map_err(|err| {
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
                            && let Ok(v) = attr.normalized_value(quick_xml::XmlVersion::default())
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
                            && let Ok(v) = attr.normalized_value(quick_xml::XmlVersion::default())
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

/// Checks if raw bytes start with an OLE2 / Compound File Binary (`.xls`) signature.
fn is_ole2_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && bytes[..8] == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]
}

/// Checks if raw bytes start with a bare BIFF2/3/4/5/8 BOF record (non-OLE2 legacy `.xls`).
fn is_raw_biff_magic(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    let rec_id = u16::from_le_bytes([bytes[0], bytes[1]]);
    matches!(rec_id, 0x0809 | 0x0409 | 0x0209 | 0x0009)
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let s = buf.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let s = buf.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64_le(buf: &[u8], off: usize) -> Option<u64> {
    let s = buf.get(off..off.checked_add(8)?)?;
    Some(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn cfb_sector_slice(bytes: &[u8], sector_size: usize, sid: u32) -> Option<&[u8]> {
    let idx = usize::try_from(sid).ok()?;
    let offset = idx.checked_add(1)?.checked_mul(sector_size)?;
    let end = offset.checked_add(sector_size)?;
    bytes.get(offset..end)
}

fn read_cfb_fat_stream(
    bytes: &[u8],
    fat: &[u32],
    sector_size: usize,
    start_sid: u32,
    max_len: usize,
) -> Result<Vec<u8>, XmlXsdError> {
    const ENDOFCHAIN: u32 = 0xFFFF_FFFE;
    const FREESECT: u32 = 0xFFFF_FFFF;

    let capped_max = max_len.min(bytes.len());
    let mut out = Vec::with_capacity(capped_max.min(64 * 1024));
    let mut cur = start_sid;
    let max_steps = (bytes.len() / sector_size).saturating_add(2);
    let mut steps = 0usize;

    while cur != ENDOFCHAIN && cur != FREESECT {
        if steps >= max_steps {
            return Err(XmlXsdError::ZipBombOrPathTraversal(
                "cyclic or runaway OLE2 FAT chain in .xls workbook".to_owned(),
            ));
        }
        steps += 1;
        let Some(sec) = cfb_sector_slice(bytes, sector_size, cur) else {
            break;
        };
        let remaining = capped_max.saturating_sub(out.len());
        if remaining == 0 {
            break;
        }
        let take = sec.len().min(remaining);
        out.extend_from_slice(&sec[..take]);
        if out.len() >= capped_max {
            break;
        }
        let next_idx = usize::try_from(cur).unwrap_or(usize::MAX);
        cur = fat.get(next_idx).copied().unwrap_or(ENDOFCHAIN);
    }
    Ok(out)
}

fn read_cfb_mini_stream(
    mini_container: &[u8],
    mini_fat: &[u32],
    mini_sector_size: usize,
    start_sid: u32,
    stream_len: usize,
) -> Result<Vec<u8>, XmlXsdError> {
    const ENDOFCHAIN: u32 = 0xFFFF_FFFE;
    const FREESECT: u32 = 0xFFFF_FFFF;

    let capped_max = stream_len.min(mini_container.len());
    let mut out = Vec::with_capacity(capped_max.min(64 * 1024));
    let mut cur = start_sid;
    let max_steps = (mini_container.len() / mini_sector_size.max(1)).saturating_add(2);
    let mut steps = 0usize;

    while cur != ENDOFCHAIN && cur != FREESECT {
        if steps >= max_steps {
            return Err(XmlXsdError::ZipBombOrPathTraversal(
                "cyclic or runaway OLE2 mini-FAT chain in .xls workbook".to_owned(),
            ));
        }
        steps += 1;
        let Some(off) = usize::try_from(cur)
            .ok()
            .and_then(|i| i.checked_mul(mini_sector_size))
        else {
            break;
        };
        let end = off
            .saturating_add(mini_sector_size)
            .min(mini_container.len());
        if off >= end {
            break;
        }
        let remaining = capped_max.saturating_sub(out.len());
        if remaining == 0 {
            break;
        }
        let take = (end - off).min(remaining);
        out.extend_from_slice(&mini_container[off..off + take]);
        if out.len() >= capped_max {
            break;
        }
        let next_idx = usize::try_from(cur).unwrap_or(usize::MAX);
        cur = mini_fat.get(next_idx).copied().unwrap_or(ENDOFCHAIN);
    }
    Ok(out)
}

fn decode_cfb_dir_name(entry: &[u8]) -> String {
    let raw_len = usize::from(read_u16_le(entry, 64).unwrap_or(0)).min(64);
    let mut units = Vec::with_capacity(raw_len / 2);
    let mut i = 0usize;
    while i + 1 < raw_len {
        let u = u16::from_le_bytes([entry[i], entry[i + 1]]);
        if u == 0 {
            break;
        }
        units.push(u);
        i += 2;
    }
    String::from_utf16_lossy(&units)
}

fn extract_ole2_workbook_stream(
    bytes: &[u8],
    forbid_macros: bool,
) -> Result<Option<Vec<u8>>, XmlXsdError> {
    const ENDOFCHAIN: u32 = 0xFFFF_FFFE;
    const FREESECT: u32 = 0xFFFF_FFFF;

    if bytes.len() < 512 {
        return Ok(None);
    }
    let sector_shift = read_u16_le(bytes, 30).unwrap_or(9);
    if sector_shift != 9 && sector_shift != 12 {
        return Ok(None);
    }
    let sector_size = 1usize << usize::from(sector_shift);
    let mini_shift = read_u16_le(bytes, 32).unwrap_or(6).min(sector_shift);
    let mini_sector_size = 1usize << usize::from(mini_shift);
    let first_dir_sector = read_u32_le(bytes, 48).unwrap_or(ENDOFCHAIN);
    let mini_cutoff = read_u32_le(bytes, 56).unwrap_or(4096);
    let first_mini_fat_sector = read_u32_le(bytes, 60).unwrap_or(ENDOFCHAIN);
    let first_difat_sector = read_u32_le(bytes, 68).unwrap_or(ENDOFCHAIN);
    let num_difat_sectors = read_u32_le(bytes, 72).unwrap_or(0);

    let max_sectors = bytes.len() / sector_size + 1;
    let mut fat_sids: Vec<u32> = Vec::new();
    for i in 0..109usize {
        if let Some(sid) = read_u32_le(bytes, 76 + i * 4)
            && sid != FREESECT
            && sid != ENDOFCHAIN
        {
            fat_sids.push(sid);
        }
    }

    let mut cur_difat = first_difat_sector;
    let mut difat_steps = 0u32;
    while cur_difat != ENDOFCHAIN
        && cur_difat != FREESECT
        && difat_steps < num_difat_sectors.min(u32::try_from(max_sectors).unwrap_or(u32::MAX))
    {
        difat_steps += 1;
        let Some(sec) = cfb_sector_slice(bytes, sector_size, cur_difat) else {
            break;
        };
        let entries_in_sec = (sector_size / 4).saturating_sub(1);
        for i in 0..entries_in_sec {
            if let Some(sid) = read_u32_le(sec, i * 4)
                && sid != FREESECT
                && sid != ENDOFCHAIN
            {
                fat_sids.push(sid);
            }
        }
        cur_difat = read_u32_le(sec, entries_in_sec * 4).unwrap_or(ENDOFCHAIN);
    }

    let mut fat: Vec<u32> = Vec::new();
    for sid in fat_sids.into_iter().take(max_sectors) {
        let Some(sec) = cfb_sector_slice(bytes, sector_size, sid) else {
            continue;
        };
        for chunk in sec.as_chunks::<4>().0 {
            fat.push(u32::from_le_bytes(*chunk));
        }
    }

    let dir_bytes = read_cfb_fat_stream(bytes, &fat, sector_size, first_dir_sector, bytes.len())?;
    let mut root_entry: Option<(u32, usize)> = None;
    let mut wb_entry: Option<(u32, usize)> = None;

    for entry in dir_bytes.as_chunks::<128>().0 {
        let obj_type = entry[66];
        if obj_type == 0 {
            continue;
        }
        let name = decode_cfb_dir_name(entry);
        let lower = name.to_ascii_lowercase();
        if forbid_macros
            && matches!(
                lower.as_str(),
                "vba" | "_vba_project_cur" | "_vba_project" | "macros"
            )
        {
            return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                "VBA macro storage '{name}' is forbidden in XLS workbook"
            )));
        }
        let start_sid = read_u32_le(entry, 116).unwrap_or(ENDOFCHAIN);
        let size_u64 = if sector_size == 512 {
            u64::from(read_u32_le(entry, 120).unwrap_or(0))
        } else {
            read_u64_le(entry, 120).unwrap_or(0)
        };
        let size = usize::try_from(size_u64)
            .unwrap_or(bytes.len())
            .min(bytes.len());

        if obj_type == 5 && root_entry.is_none() {
            root_entry = Some((start_sid, size));
        } else if obj_type == 2 && (lower == "workbook" || lower == "book") && wb_entry.is_none() {
            wb_entry = Some((start_sid, size));
        }
    }

    let Some((wb_sid, wb_size)) = wb_entry else {
        return Ok(None);
    };
    if wb_size == 0 {
        return Ok(Some(Vec::new()));
    }

    if wb_size < usize::try_from(mini_cutoff).unwrap_or(4096)
        && let Some((root_sid, root_size)) = root_entry
        && root_size > 0
        && first_mini_fat_sector != ENDOFCHAIN
        && first_mini_fat_sector != FREESECT
    {
        let mini_fat_bytes =
            read_cfb_fat_stream(bytes, &fat, sector_size, first_mini_fat_sector, bytes.len())?;
        let mut mini_fat = Vec::with_capacity(mini_fat_bytes.len() / 4);
        for c in mini_fat_bytes.as_chunks::<4>().0 {
            mini_fat.push(u32::from_le_bytes(*c));
        }
        let mini_container = read_cfb_fat_stream(bytes, &fat, sector_size, root_sid, root_size)?;
        let stream = read_cfb_mini_stream(
            &mini_container,
            &mini_fat,
            mini_sector_size,
            wb_sid,
            wb_size,
        )?;
        return Ok(Some(stream));
    }

    let stream = read_cfb_fat_stream(bytes, &fat, sector_size, wb_sid, wb_size)?;
    Ok(Some(stream))
}

#[derive(Default)]
struct BiffSheetBounds {
    dim_rows: usize,
    dim_cols: usize,
    min_row: Option<usize>,
    max_row: Option<usize>,
    min_col: Option<usize>,
    max_col: Option<usize>,
    populated_cells: usize,
}

impl BiffSheetBounds {
    fn observe_coord(
        &mut self,
        row: usize,
        col: usize,
        max_rows: usize,
        max_cells: usize,
    ) -> Result<(), XmlXsdError> {
        self.min_row = Some(self.min_row.map_or(row, |m| m.min(row)));
        self.max_row = Some(self.max_row.map_or(row, |m| m.max(row)));
        self.min_col = Some(self.min_col.map_or(col, |m| m.min(col)));
        self.max_col = Some(self.max_col.map_or(col, |m| m.max(col)));
        let (height, width) = self.effective_size();
        if height > max_rows {
            return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                "XLS worksheet row span {height} exceeds ceiling {max_rows} before materialization"
            )));
        }
        let rect = height.saturating_mul(width);
        if rect > max_cells {
            return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                "XLS sparse worksheet span {height}x{width}={rect} exceeds cell ceiling {max_cells} before materialization"
            )));
        }
        Ok(())
    }

    fn effective_size(&self) -> (usize, usize) {
        let actual_h = match (self.min_row, self.max_row) {
            (Some(lo), Some(hi)) => hi.saturating_sub(lo).saturating_add(1),
            _ => 0,
        };
        let actual_w = match (self.min_col, self.max_col) {
            (Some(lo), Some(hi)) => hi.saturating_sub(lo).saturating_add(1),
            _ => 0,
        };
        (self.dim_rows.max(actual_h), self.dim_cols.max(actual_w))
    }
}

fn prescreen_biff_worksheet(
    biff: &[u8],
    start_offset: usize,
    max_rows: usize,
    max_cells: usize,
) -> Result<(usize, usize), XmlXsdError> {
    let mut bounds = BiffSheetBounds::default();
    let mut off = start_offset;
    let mut saw_bof = false;

    while off + 4 <= biff.len() {
        let rec_id = u16::from_le_bytes([biff[off], biff[off + 1]]);
        let rec_len = usize::from(u16::from_le_bytes([biff[off + 2], biff[off + 3]]));
        let data_start = off + 4;
        let Some(data_end) = data_start.checked_add(rec_len) else {
            break;
        };
        if data_end > biff.len() {
            break;
        }
        let payload = &biff[data_start..data_end];
        off = data_end;

        match rec_id {
            0x0809 | 0x0409 | 0x0209 | 0x0009 => {
                if saw_bof {
                    // Nested substream (e.g. embedded chart); skip until its EOF.
                    let mut nested = 1usize;
                    while nested > 0 && off + 4 <= biff.len() {
                        let nid = u16::from_le_bytes([biff[off], biff[off + 1]]);
                        let nlen = usize::from(u16::from_le_bytes([biff[off + 2], biff[off + 3]]));
                        off = off.saturating_add(4).saturating_add(nlen);
                        if matches!(nid, 0x0809 | 0x0409 | 0x0209 | 0x0009) {
                            nested += 1;
                        } else if nid == 0x000A {
                            nested -= 1;
                        }
                    }
                } else {
                    saw_bof = true;
                }
            }
            0x000A => break, // EOF of worksheet substream
            0x0200 => {
                // DIMENSIONS record (BIFF8: 14 bytes u32 rows; BIFF5: 10 bytes u16 rows)
                let (r_span, c_span) = if payload.len() >= 14 {
                    let rw_mic = usize::try_from(read_u32_le(payload, 0).unwrap_or(0)).unwrap_or(0);
                    let rw_mac = usize::try_from(read_u32_le(payload, 4).unwrap_or(0)).unwrap_or(0);
                    let col_mic = usize::from(read_u16_le(payload, 8).unwrap_or(0));
                    let col_mac = usize::from(read_u16_le(payload, 10).unwrap_or(0));
                    (
                        rw_mac.saturating_sub(rw_mic),
                        col_mac.saturating_sub(col_mic),
                    )
                } else if payload.len() >= 10 {
                    let rw_mic = usize::from(read_u16_le(payload, 0).unwrap_or(0));
                    let rw_mac = usize::from(read_u16_le(payload, 2).unwrap_or(0));
                    let col_mic = usize::from(read_u16_le(payload, 4).unwrap_or(0));
                    let col_mac = usize::from(read_u16_le(payload, 6).unwrap_or(0));
                    (
                        rw_mac.saturating_sub(rw_mic),
                        col_mac.saturating_sub(col_mic),
                    )
                } else {
                    (0, 0)
                };
                bounds.dim_rows = bounds.dim_rows.max(r_span);
                bounds.dim_cols = bounds.dim_cols.max(c_span);
                let (h, w) = bounds.effective_size();
                if h > max_rows {
                    return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                        "XLS DIMENSIONS row span {h} exceeds ceiling {max_rows} before materialization"
                    )));
                }
                let rect = h.saturating_mul(w);
                if rect > max_cells {
                    return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                        "XLS DIMENSIONS span {h}x{w}={rect} exceeds cell ceiling {max_cells} before materialization"
                    )));
                }
            }
            // Single-cell records: BLANK, NUMBER, LABEL, BOOLERR, RK, LABELSST, RSTRING, FORMULA
            0x0201 | 0x0203 | 0x0204 | 0x0205 | 0x027E | 0x00FD | 0x00D6 | 0x0006 | 0x0406 => {
                if payload.len() >= 4 {
                    let rw = usize::from(read_u16_le(payload, 0).unwrap_or(0));
                    let col = usize::from(read_u16_le(payload, 2).unwrap_or(0));
                    bounds.populated_cells = bounds.populated_cells.saturating_add(1);
                    if bounds.populated_cells > max_cells {
                        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                            "XLS populated cell count exceeds ceiling {max_cells} before materialization"
                        )));
                    }
                    bounds.observe_coord(rw, col, max_rows, max_cells)?;
                }
            }
            // Multi-column records: MULRK (0x00BD), MULBLANK (0x00BE)
            0x00BD | 0x00BE => {
                if payload.len() >= 6 {
                    let rw = usize::from(read_u16_le(payload, 0).unwrap_or(0));
                    let col_first = usize::from(read_u16_le(payload, 2).unwrap_or(0));
                    let col_last =
                        usize::from(read_u16_le(payload, payload.len() - 2).unwrap_or(0));
                    bounds.observe_coord(rw, col_first, max_rows, max_cells)?;
                    bounds.observe_coord(rw, col_last, max_rows, max_cells)?;
                }
            }
            // MERGECELLS (0x00E5)
            0x00E5 if payload.len() >= 2 => {
                let count = usize::from(read_u16_le(payload, 0).unwrap_or(0));
                for idx in 0..count {
                    let base = 2 + idx * 8;
                    if base + 8 > payload.len() {
                        break;
                    }
                    let r0 = usize::from(read_u16_le(payload, base).unwrap_or(0));
                    let r1 = usize::from(read_u16_le(payload, base + 2).unwrap_or(0));
                    let c0 = usize::from(read_u16_le(payload, base + 4).unwrap_or(0));
                    let c1 = usize::from(read_u16_le(payload, base + 6).unwrap_or(0));
                    bounds.observe_coord(r0, c0, max_rows, max_cells)?;
                    bounds.observe_coord(r1, c1, max_rows, max_cells)?;
                }
            }
            _ => {}
        }
    }

    Ok(bounds.effective_size())
}

fn prescreen_biff_stream(
    biff: &[u8],
    max_rows: usize,
    max_cells: usize,
) -> Result<(), XmlXsdError> {
    let mut sheet_offsets: Vec<usize> = Vec::new();
    let mut off = 0usize;

    // Scan workbook globals substream for BoundSheet (0x0085) offsets.
    while off + 4 <= biff.len() {
        let rec_id = u16::from_le_bytes([biff[off], biff[off + 1]]);
        let rec_len = usize::from(u16::from_le_bytes([biff[off + 2], biff[off + 3]]));
        let data_start = off + 4;
        let Some(data_end) = data_start.checked_add(rec_len) else {
            break;
        };
        if data_end > biff.len() {
            break;
        }
        let payload = &biff[data_start..data_end];
        off = data_end;

        if rec_id == 0x0085 && payload.len() >= 6 {
            let lb_ply_pos = usize::try_from(read_u32_le(payload, 0).unwrap_or(0)).unwrap_or(0);
            // `calamine` iterates every recognized BoundSheet type (0x00 Worksheet, 0x01 MacroSheet,
            // 0x02 ChartSheet, 0x06 Vba) and reserves memory on `DIMENSIONS` (0x0200) before
            // returning control; prescreen every BoundSheet offset regardless of sheet type.
            if lb_ply_pos < biff.len() {
                sheet_offsets.push(lb_ply_pos);
            }
        } else if rec_id == 0x000A {
            break;
        }
    }

    // Fallback for bare BIFF2/3/4 single-sheet streams without BoundSheet records.
    if sheet_offsets.is_empty() && is_raw_biff_magic(biff) {
        sheet_offsets.push(0);
    }

    let mut total_rows: usize = 0;
    let mut total_rect_cells: usize = 0;
    for ws_off in sheet_offsets {
        let (h, w) = prescreen_biff_worksheet(biff, ws_off, max_rows, max_cells)?;
        total_rows = total_rows.saturating_add(h);
        if total_rows > max_rows {
            return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                "XLS cumulative row span {total_rows} exceeds ceiling {max_rows} before materialization"
            )));
        }
        let rect = h.saturating_mul(w);
        total_rect_cells = total_rect_cells.saturating_add(rect);
        if total_rect_cells > max_cells {
            return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                "XLS cumulative cell span {total_rect_cells} exceeds ceiling {max_cells} before materialization"
            )));
        }
    }
    Ok(())
}

/// Pre-screens legacy binary `.xls` workbooks (OLE2/CFB + BIFF5/BIFF8 and raw BIFF) BEFORE
/// `calamine` opens the workbook or materializes dense `Range<Data>` grids, blocking sparse OOM
/// sheets with `ZipBombOrPathTraversal` (`status 30`).
fn prescreen_xls_limits(
    workbook_bytes: &[u8],
    options: &CalamineParseOptions,
    max_rows: usize,
    max_cells: usize,
) -> Result<(), XmlXsdError> {
    if is_ole2_magic(workbook_bytes) {
        if let Some(biff_stream) =
            extract_ole2_workbook_stream(workbook_bytes, options.forbid_macros)?
        {
            prescreen_biff_stream(&biff_stream, max_rows, max_cells)?;
        }
    } else if is_raw_biff_magic(workbook_bytes) {
        prescreen_biff_stream(workbook_bytes, max_rows, max_cells)?;
    }
    Ok(())
}

/// Pre-screens `.xlsb` (BIFF12 inside ZIP) worksheet dimension records (`BrtWsDim = 0x0094`)
/// BEFORE `calamine` allocates dense ranges.
fn prescreen_xlsb_limits(
    workbook_bytes: &[u8],
    max_rows: usize,
    max_cells: usize,
) -> Result<(), XmlXsdError> {
    let mut archive = ZipArchive::new(Cursor::new(workbook_bytes)).map_err(|e| {
        XmlXsdError::ZipBombOrPathTraversal(format!("invalid XLSB ZIP container: {e}"))
    })?;
    let mut total_rows: usize = 0;
    let mut total_rect_cells: usize = 0;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| XmlXsdError::ZipBombOrPathTraversal(format!("invalid XLSB entry: {e}")))?;
        let lower = entry
            .name()
            .map_err(|e| {
                XmlXsdError::ZipBombOrPathTraversal(format!("invalid XLSB entry name: {e}"))
            })?
            .to_ascii_lowercase();
        if !lower.starts_with("xl/worksheets/") || !lower.ends_with(".bin") {
            continue;
        }
        let mut data = Vec::new();
        entry.read_to_end(&mut data).map_err(|e| {
            XmlXsdError::XmlMalformedOrEncoding(format!("failed reading XLSB worksheet: {e}"))
        })?;
        // Scan BIFF12 variable-length records for BrtWsDim (record id 0x0094, 16-byte RfX).
        let mut pos = 0usize;
        while pos < data.len() {
            // Decode BIFF12 record id (1 or 2 bytes)
            let b0 = data[pos];
            pos += 1;
            let rec_id: u16 = if (b0 & 0x80) != 0 && pos < data.len() {
                let b1 = data[pos];
                pos += 1;
                u16::from(b0 & 0x7F) | (u16::from(b1 & 0x7F) << 7)
            } else {
                u16::from(b0)
            };
            // Decode BIFF12 record length (1..=4 bytes base-128 varint)
            let mut rec_len: usize = 0;
            for shift in [0u32, 7, 14, 21] {
                if pos >= data.len() {
                    break;
                }
                let lb = data[pos];
                pos += 1;
                rec_len |= usize::from(lb & 0x7F) << shift;
                if (lb & 0x80) == 0 {
                    break;
                }
            }
            let Some(end) = pos.checked_add(rec_len) else {
                break;
            };
            if end > data.len() {
                break;
            }
            if rec_id == 0x0094 && rec_len >= 16 {
                let r0 = usize::try_from(read_u32_le(&data[pos..end], 0).unwrap_or(0)).unwrap_or(0);
                let r1 = usize::try_from(read_u32_le(&data[pos..end], 4).unwrap_or(0)).unwrap_or(0);
                let c0 = usize::try_from(read_u32_le(&data[pos..end], 8).unwrap_or(0)).unwrap_or(0);
                let c1 =
                    usize::try_from(read_u32_le(&data[pos..end], 12).unwrap_or(0)).unwrap_or(0);
                let h = r1.saturating_sub(r0).saturating_add(1);
                let w = c1.saturating_sub(c0).saturating_add(1);
                total_rows = total_rows.saturating_add(h);
                let rect = h.saturating_mul(w);
                total_rect_cells = total_rect_cells.saturating_add(rect);
                if total_rows > max_rows || total_rect_cells > max_cells {
                    return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                        "XLSB worksheet span {h}x{w} exceeds ceiling before materialization"
                    )));
                }
            }
            pos = end;
        }
    }
    Ok(())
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
    let parsed = parse_calamine_bytes(workbook_bytes, options)?;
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

#[cfg(test)]
mod tests {
    use super::*;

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
