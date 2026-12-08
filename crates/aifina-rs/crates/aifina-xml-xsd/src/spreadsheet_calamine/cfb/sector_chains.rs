use crate::XmlXsdError;

pub(super) fn cfb_sector_slice(bytes: &[u8], sector_size: usize, sid: u32) -> Option<&[u8]> {
    let idx = usize::try_from(sid).ok()?;
    let offset = idx.checked_add(1)?.checked_mul(sector_size)?;
    let end = offset.checked_add(sector_size)?;
    bytes.get(offset..end)
}

pub(super) fn read_cfb_fat_stream(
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

pub(super) fn read_cfb_mini_stream(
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
