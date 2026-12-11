use super::*;

/// Parses an A1-style OOXML cell reference (`A1`, `XFD1048576`) into 0-based `(row, col)`.
pub(super) fn parse_cell_ref(cell_ref: &str) -> Result<(usize, usize), XmlXsdError> {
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
pub(super) fn parse_cell_range(range_ref: &str) -> Result<CellCoordRange, XmlXsdError> {
    if let Some((start_s, end_s)) = range_ref.split_once(':') {
        let s = parse_cell_ref(start_s)?;
        let e = parse_cell_ref(end_s)?;
        Ok(((s.0.min(e.0), s.1.min(e.1)), (s.0.max(e.0), s.1.max(e.1))))
    } else {
        let p = parse_cell_ref(range_ref)?;
        Ok((p, p))
    }
}

pub(super) fn local_xml_name(raw: &[u8]) -> Result<String, XmlXsdError> {
    let s = std::str::from_utf8(raw).map_err(|e| {
        XmlXsdError::XmlMalformedOrEncoding(format!("invalid UTF-8 XML name in spreadsheet: {e}"))
    })?;
    Ok(s.rsplit_once(':').map_or(s, |(_, local)| local).to_owned())
}

pub(super) fn read_zip_entry_text(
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

pub(super) fn normalize_ooxml_target(target: &str) -> String {
    let t = target.trim();
    if let Some(stripped) = t.strip_prefix('/') {
        stripped.to_owned()
    } else if t.starts_with("xl/") {
        t.to_owned()
    } else {
        format!("xl/{t}")
    }
}
