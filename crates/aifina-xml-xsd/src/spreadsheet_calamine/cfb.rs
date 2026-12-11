use crate::XmlXsdError;

mod sector_chains;
use sector_chains::{cfb_sector_slice, read_cfb_fat_stream, read_cfb_mini_stream};

/// Checks if raw bytes start with an OLE2 / Compound File Binary (`.xls`) signature.
pub(super) fn is_ole2_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && bytes[..8] == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]
}

/// Checks if raw bytes start with a bare BIFF2/3/4/5/8 BOF record (non-OLE2 legacy `.xls`).
pub(super) fn is_raw_biff_magic(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    let rec_id = u16::from_le_bytes([bytes[0], bytes[1]]);
    matches!(rec_id, 0x0809 | 0x0409 | 0x0209 | 0x0009)
}

pub(super) fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let s = buf.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

pub(super) fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let s = buf.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64_le(buf: &[u8], off: usize) -> Option<u64> {
    let s = buf.get(off..off.checked_add(8)?)?;
    Some(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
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

pub(super) fn extract_ole2_workbook_stream(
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
