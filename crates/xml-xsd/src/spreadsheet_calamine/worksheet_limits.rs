use super::*;

pub(super) fn check_xlsx_dimension_attr(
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
pub(super) fn update_and_check_span_bounds(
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

pub(super) fn decode_ooxml_cell(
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
