use std::collections::BTreeMap;
use std::io::{BufReader, Cursor};

use quick_xml::{Reader as XmlReader, events::Event};
use zip::ZipArchive;

use super::{
    CalamineParseOptions, CellValue, ParsedCell, ParsedRow, ParsedSheet, ParsedSpreadsheet,
    check_xlsx_dimension_attr, decode_ooxml_cell, local_xml_name, parse_cell_range, parse_cell_ref,
    update_and_check_span_bounds, workbook,
};
use crate::XmlXsdError;

/// Parses an OOXML `.xlsx` workbook directly via streaming `quick-xml` so:
/// 1. Row, populated-cell, and sparse bounding-span ceilings are enforced BEFORE allocating dense
///    structures (`status 30` immediately on sparse OOM bombs).
/// 2. Numeric `<v>` strings are converted directly to `rust_decimal::Decimal` with zero `f64`
///    rounding or mantissa loss.
pub(super) fn parse_xlsx_streaming_exact(
    workbook_bytes: &[u8],
    options: &CalamineParseOptions,
    max_rows: usize,
    max_cells: usize,
) -> Result<ParsedSpreadsheet, XmlXsdError> {
    let mut archive = ZipArchive::new(Cursor::new(workbook_bytes)).map_err(|e| {
        XmlXsdError::ZipBombOrPathTraversal(format!("invalid XLSX ZIP container: {e}"))
    })?;

    let selected_sheets = workbook::selected_sheets(&mut archive, options)?;
    let shared_strings = workbook::shared_strings(&mut archive, max_cells)?;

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
