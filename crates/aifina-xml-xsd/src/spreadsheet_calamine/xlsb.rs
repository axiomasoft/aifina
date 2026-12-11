use super::*;

/// Pre-screens `.xlsb` (BIFF12 inside ZIP) worksheet dimension records (`BrtWsDim = 0x0094`)
/// BEFORE `calamine` allocates dense ranges.
pub(super) fn prescreen_xlsb_limits(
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
