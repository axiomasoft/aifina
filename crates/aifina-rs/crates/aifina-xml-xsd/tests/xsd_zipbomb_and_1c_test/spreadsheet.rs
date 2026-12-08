use super::*;

/// Builds a minimal valid `.xlsx` workbook in memory with custom `<sheetData>` XML.
fn build_xlsx_with_sheet_xml(sheet_xml: &[u8], include_vba_macro: bool) -> Result<Vec<u8>, String> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut w = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default();

        w.start_file("[Content_Types].xml", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
        )
        .map_err(|e| e.to_string())?;

        w.start_file("_rels/.rels", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
        )
        .map_err(|e| e.to_string())?;

        w.start_file("xl/workbook.xml", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="OSV" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
        )
        .map_err(|e| e.to_string())?;

        w.start_file("xl/_rels/workbook.xml.rels", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
        )
        .map_err(|e| e.to_string())?;

        w.start_file("xl/worksheets/sheet1.xml", opts)
            .map_err(|e| e.to_string())?;
        w.write_all(sheet_xml).map_err(|e| e.to_string())?;

        if include_vba_macro {
            w.start_file("xl/vbaProject.bin", opts)
                .map_err(|e| e.to_string())?;
            w.write_all(b"VBA_MACRO_PAYLOAD")
                .map_err(|e| e.to_string())?;
        }

        w.finish().map_err(|e| e.to_string())?;
    }
    Ok(cursor.into_inner())
}

fn build_minimal_xlsx(include_vba_macro: bool) -> Result<Vec<u8>, String> {
    build_xlsx_with_sheet_xml(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Account</t></is></c>
      <c r="B1"><v>12345.67</v></c>
    </row>
  </sheetData>
</worksheet>"#,
        include_vba_macro,
    )
}

#[test]
fn calamine_parses_exact_decimal_mantissa_blocks_sparse_oom_and_macros() -> Result<(), String> {
    let xlsx = build_minimal_xlsx(false)?;
    let parsed =
        parse_calamine_bytes(&xlsx, &CalamineParseOptions::default()).map_err(|e| e.to_string())?;
    assert_eq!(parsed.sheets.len(), 1);
    assert_eq!(parsed.sheets[0].name, "OSV");
    assert_eq!(parsed.total_rows, 1);
    assert_eq!(
        parsed.sheets[0].rows[0].cells[1].value,
        CellValue::Decimal {
            decimal_str: "12345.67".to_owned(),
            minor_units_i64: Some(1_234_567),
        }
    );

    // Major 11: Two decimal values beyond f64 53-bit precision that collide when rounded to f64
    // (`12345678901234567.01` vs `12345678901234567.02`) MUST stay distinct with exact kopecks!
    let high_prec_xlsx = build_xlsx_with_sheet_xml(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1"><v>12345678901234567.01</v></c>
      <c r="B1"><v>12345678901234567.02</v></c>
    </row>
  </sheetData>
</worksheet>"#,
        false,
    )?;
    let hp_parsed = parse_calamine_bytes(&high_prec_xlsx, &CalamineParseOptions::default())
        .map_err(|e| e.to_string())?;
    assert_eq!(
        hp_parsed.sheets[0].rows[0].cells[0].value,
        CellValue::Decimal {
            decimal_str: "12345678901234567.01".to_owned(),
            minor_units_i64: Some(1_234_567_890_123_456_701),
        }
    );
    assert_eq!(
        hp_parsed.sheets[0].rows[0].cells[1].value,
        CellValue::Decimal {
            decimal_str: "12345678901234567.02".to_owned(),
            minor_units_i64: Some(1_234_567_890_123_456_702),
        }
    );
    assert_ne!(
        hp_parsed.sheets[0].rows[0].cells[0].value,
        hp_parsed.sheets[0].rows[0].cells[1].value
    );

    // Major 10: Sparse OOM bomb with only 2 populated cells at A1 and XFD1048576 (no <dimension>!)
    // MUST abort immediately with status 30 BEFORE allocating a rectangular range!
    let sparse_bomb = build_xlsx_with_sheet_xml(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1"><v>1</v></c></row>
    <row r="1048576"><c r="XFD1048576"><v>2</v></c></row>
  </sheetData>
</worksheet>"#,
        false,
    )?;
    let sparse_err = parse_calamine_bytes(&sparse_bomb, &CalamineParseOptions::default())
        .err()
        .ok_or_else(|| "expected sparse OOM bomb rejection".to_owned())?;
    assert_eq!(
        sparse_err.ffi_status_code(),
        AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
    );

    let macro_xlsx = build_minimal_xlsx(true)?;
    let err = parse_calamine_bytes(&macro_xlsx, &CalamineParseOptions::default())
        .err()
        .ok_or_else(|| "expected macro binary rejection".to_owned())?;
    assert_eq!(
        err.ffi_status_code(),
        AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
    );

    // Round 2 Major 8: Long fractional mantissa (> 28 digits) MUST NOT be silently rounded by
    // Decimal::from_str; exact original value must be preserved verbatim (and huge exponent rejected).
    let long_mantissa_xlsx = build_xlsx_with_sheet_xml(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1"><v>0.123456789012345678901234567899</v></c>
      <c r="B1"><v>1.5e-30</v></c>
    </row>
  </sheetData>
</worksheet>"#,
        false,
    )?;
    let lm_parsed = parse_calamine_bytes(&long_mantissa_xlsx, &CalamineParseOptions::default())
        .map_err(|e| e.to_string())?;
    assert_eq!(
        lm_parsed.sheets[0].rows[0].cells[0].value,
        CellValue::Decimal {
            decimal_str: "0.123456789012345678901234567899".to_owned(),
            minor_units_i64: None,
        }
    );
    assert_eq!(
        lm_parsed.sheets[0].rows[0].cells[1].value,
        CellValue::Decimal {
            decimal_str: "0.0000000000000000000000000000015".to_owned(),
            minor_units_i64: None,
        }
    );
    let absurd_exp_xlsx = build_xlsx_with_sheet_xml(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1"><v>1.5e-500</v></c></row>
  </sheetData>
</worksheet>"#,
        false,
    )?;
    let absurd_err = parse_calamine_bytes(&absurd_exp_xlsx, &CalamineParseOptions::default())
        .err()
        .ok_or_else(|| {
            "extreme scientific exponent must fail instead of rounding to 0".to_owned()
        })?;
    assert_eq!(
        absurd_err.ffi_status_code(),
        AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING
    );

    // Round 2 Major 7: Sparse `.xls` (OLE2 + BIFF8) with only 2 cells at (0,0) and (65535,255)
    // (16_777_216 rectangular cells, even with a falsified tiny DIMENSIONS record!) MUST abort
    // with status 30 BEFORE `calamine::worksheet_range` materializes a dense grid!
    let sparse_xls = build_synthetic_ole2_biff8_xls(65_535, 255);
    let xls_err = parse_calamine_bytes(&sparse_xls, &CalamineParseOptions::default())
        .err()
        .ok_or_else(|| {
            "sparse .xls OOM bomb must be rejected before dense allocation".to_owned()
        })?;
    assert_eq!(
        xls_err.ffi_status_code(),
        AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
    );

    Ok(())
}

/// Builds a minimal valid OLE2/CFB + BIFF8 `.xls` containing 1 worksheet with 2 RK cells at
/// `(0, 0)` and `(far_row, far_col)` and a tiny deceptive `DIMENSIONS` record (`1x1`).
fn build_synthetic_ole2_biff8_xls(far_row: u16, far_col: u16) -> Vec<u8> {
    fn push_rec(buf: &mut Vec<u8>, id: u16, payload: &[u8]) {
        buf.extend_from_slice(&id.to_le_bytes());
        buf.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        buf.extend_from_slice(payload);
    }

    // Build BIFF8 Workbook stream: Globals substream + Worksheet substream.
    let mut globals = Vec::new();
    // BOF (0x0809): version BIFF8 (0x0600), type WorkbookGlobals (0x0005)
    let bof_globals: [u8; 16] = [
        0x00, 0x06, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00,
        0x00,
    ];
    push_rec(&mut globals, 0x0809, &bof_globals);

    // Reserve BoundSheet8 (0x0085): 4-byte lbPlyPos + 2-byte flags + 1-byte len + 1-byte flags + "S1"
    let bs_offset_pos = globals.len() + 4;
    let bs_payload: [u8; 10] = [0, 0, 0, 0, 0x00, 0x00, 2, 0x00, b'S', b'1'];
    push_rec(&mut globals, 0x0085, &bs_payload);
    // EOF (0x000A)
    push_rec(&mut globals, 0x000A, &[]);

    let ws_offset = globals.len() as u32;
    globals[bs_offset_pos..bs_offset_pos + 4].copy_from_slice(&ws_offset.to_le_bytes());

    let mut biff = globals;
    // Worksheet BOF (0x0809): type Worksheet (0x0010)
    let bof_ws: [u8; 16] = [
        0x00, 0x06, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00,
        0x00,
    ];
    push_rec(&mut biff, 0x0809, &bof_ws);
    // Deceptive small DIMENSIONS (0x0200): rwMic=0, rwMac=1, colMic=0, colMac=1
    let mut dim = [0u8; 14];
    dim[4..8].copy_from_slice(&1u32.to_le_bytes());
    dim[10..12].copy_from_slice(&1u16.to_le_bytes());
    push_rec(&mut biff, 0x0200, &dim);
    // Cell 1: RK (0x027E) at (0, 0)
    let mut rk1 = [0u8; 10];
    rk1[6..10].copy_from_slice(&((1i32 << 2) | 0x02).to_le_bytes());
    push_rec(&mut biff, 0x027E, &rk1);
    // Cell 2: RK (0x027E) at (far_row, far_col)
    let mut rk2 = [0u8; 10];
    rk2[0..2].copy_from_slice(&far_row.to_le_bytes());
    rk2[2..4].copy_from_slice(&far_col.to_le_bytes());
    rk2[6..10].copy_from_slice(&((2i32 << 2) | 0x02).to_le_bytes());
    push_rec(&mut biff, 0x027E, &rk2);
    // EOF (0x000A)
    push_rec(&mut biff, 0x000A, &[]);

    // Pad Workbook stream to >= 4096 bytes so it uses regular FAT sectors (8 sectors of 512 bytes).
    let wb_len = biff.len().max(4096);
    biff.resize(wb_len, 0);
    let wb_sectors = wb_len.div_ceil(512);

    // Wrap in valid OLE2/CFB v3 (512-byte sectors):
    // Sector 0 = FAT, Sector 1 = Directory, Sectors 2..(2 + wb_sectors) = Workbook stream.
    let mut cfb = vec![0u8; (1 + 2 + wb_sectors) * 512];
    // Header
    cfb[0..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
    cfb[24..26].copy_from_slice(&0x003Eu16.to_le_bytes()); // minor version
    cfb[26..28].copy_from_slice(&0x0003u16.to_le_bytes()); // major version 3
    cfb[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes()); // little-endian BOM
    cfb[30..32].copy_from_slice(&9u16.to_le_bytes()); // sector shift = 512
    cfb[32..34].copy_from_slice(&6u16.to_le_bytes()); // mini sector shift = 64
    cfb[44..48].copy_from_slice(&1u32.to_le_bytes()); // 1 FAT sector
    cfb[48..52].copy_from_slice(&1u32.to_le_bytes()); // first dir sector = 1
    cfb[56..60].copy_from_slice(&4096u32.to_le_bytes()); // mini stream cutoff
    cfb[60..64].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes()); // no mini FAT
    cfb[68..72].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes()); // no extra DIFAT
    // DIFAT[0] = sector 0, rest FREESECT
    cfb[76..80].copy_from_slice(&0u32.to_le_bytes());
    for i in 1..109 {
        cfb[76 + i * 4..80 + i * 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    }

    // Sector 0 (offset 512): FAT
    let fat_off = 512;
    for i in 0..128 {
        cfb[fat_off + i * 4..fat_off + i * 4 + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    }
    cfb[fat_off..fat_off + 4].copy_from_slice(&0xFFFF_FFFDu32.to_le_bytes()); // FATSECT
    cfb[fat_off + 4..fat_off + 8].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes()); // dir ENDOFCHAIN
    for s in 0..wb_sectors {
        let sid = 2 + s;
        let next = if s + 1 < wb_sectors {
            (sid + 1) as u32
        } else {
            0xFFFF_FFFEu32
        };
        cfb[fat_off + sid * 4..fat_off + sid * 4 + 4].copy_from_slice(&next.to_le_bytes());
    }

    // Sector 1 (offset 1024): Directory (Entry 0 = Root Entry, Entry 1 = Workbook)
    let dir_off = 1024;
    let write_dir_name = |buf: &mut [u8], name: &str| {
        let utf16: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        for (i, u) in utf16.iter().enumerate() {
            buf[i * 2..i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        let byte_len = (utf16.len() * 2) as u16;
        buf[64..66].copy_from_slice(&byte_len.to_le_bytes());
    };
    write_dir_name(&mut cfb[dir_off..dir_off + 128], "Root Entry");
    cfb[dir_off + 66] = 5; // Root Storage
    cfb[dir_off + 67] = 1; // black
    cfb[dir_off + 68..dir_off + 72].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    cfb[dir_off + 72..dir_off + 76].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    cfb[dir_off + 76..dir_off + 80].copy_from_slice(&1u32.to_le_bytes()); // child = Entry 1
    cfb[dir_off + 116..dir_off + 120].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes());

    let wb_dir_off = dir_off + 128;
    write_dir_name(&mut cfb[wb_dir_off..wb_dir_off + 128], "Workbook");
    cfb[wb_dir_off + 66] = 2; // Stream
    cfb[wb_dir_off + 67] = 1;
    cfb[wb_dir_off + 68..wb_dir_off + 72].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    cfb[wb_dir_off + 72..wb_dir_off + 76].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    cfb[wb_dir_off + 76..wb_dir_off + 80].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    cfb[wb_dir_off + 116..wb_dir_off + 120].copy_from_slice(&2u32.to_le_bytes()); // start sector = 2
    cfb[wb_dir_off + 120..wb_dir_off + 124].copy_from_slice(&(wb_len as u32).to_le_bytes());

    // Sectors 2..: Workbook stream
    cfb[1536..1536 + biff.len()].copy_from_slice(&biff);
    cfb
}
