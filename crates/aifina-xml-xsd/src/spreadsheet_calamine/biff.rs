use super::*;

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

pub(super) fn prescreen_biff_stream(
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
pub(super) fn prescreen_xls_limits(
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
