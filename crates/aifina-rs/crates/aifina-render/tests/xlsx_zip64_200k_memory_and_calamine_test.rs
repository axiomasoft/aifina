//! End-to-end tests for O(1) streaming ZIP64 `.xlsx` (200k rows, calamine, signed kopecks).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs::File;
use std::io::{Cursor, Read as _};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use aifina_render::xlsx_zip64_stream::{ColumnKind, XlsxCell};
use aifina_render::{
    AifinaRsXlsxWriter, MAX_BATCH_BYTES, MAX_BATCH_ROWS, MAX_WRITER_BUFFER_BYTES, OverflowPolicy,
    RenderError, WorkbookSpec, XlsxRow, format_minor_kopecks,
};
use calamine::{Data, Reader, Xlsx};
use zip::ZipArchive;

fn unique_temp_xlsx_path(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "aifina_p12_{tag}_{}_{nanos}.xlsx",
        std::process::id()
    ))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn make_osv_spec(overflow_policy: OverflowPolicy) -> Vec<u8> {
    let spec = WorkbookSpec {
        sheet_name: "ОСВ 200к".to_owned(),
        headers: vec![
            "Счёт".to_owned(),
            "Субконто".to_owned(),
            "Сальдо Дт".to_owned(),
            "Оборот Кт".to_owned(),
        ],
        column_kinds: vec![
            ColumnKind::Text,
            ColumnKind::Text,
            ColumnKind::MoneyMinor,
            ColumnKind::MoneyMinor,
        ],
        with_subtotal_row: true,
        overflow_policy,
    };
    serde_jcs::to_vec(&spec).expect("JCS spec")
}

#[test]
fn streaming_zip64_200k_rows_o1_memory_data_descriptor_and_calamine_roundtrip() {
    let out_path = unique_temp_xlsx_path("200k");
    let spec_jcs = make_osv_spec(OverflowPolicy::FailClosed);

    let (mut writer, init_chunk) =
        AifinaRsXlsxWriter::begin(&spec_jcs, Some(&out_path)).expect("begin file-backed writer");
    assert!(init_chunk.is_empty());

    let mut expected_total_dt: i64 = 0;
    let mut expected_total_kt: i64 = 0;

    // Emit 200 batches of 1,000 rows = 200,000 data rows, with 4-level outline groups.
    let mut ndjson_buf = String::with_capacity(128 * 1024);
    for batch_idx in 0_u64..200 {
        ndjson_buf.clear();
        for row_in_batch in 0_u64..1_000 {
            let seq = batch_idx * 1_000 + row_in_batch + 1;
            let dt_minor =
                i64::try_from((seq % 9_999) + 1).unwrap() * 100 + i64::try_from(seq % 100).unwrap();
            let kt_minor = -dt_minor;
            expected_total_dt += dt_minor;
            expected_total_kt += kt_minor;

            let outline = u8::try_from((seq % 4) + 1).unwrap();
            let row = XlsxRow {
                cells: vec![
                    XlsxCell::Text {
                        value: format!("60.0{}", (seq % 2) + 1),
                    },
                    XlsxCell::Text {
                        value: format!("Контрагент #{seq}"),
                    },
                    XlsxCell::MoneyMinor { minor: dt_minor },
                    XlsxCell::MoneyMinor { minor: kt_minor },
                ],
                outline_level: Some(outline),
                is_summary: false,
            };
            let line = serde_json::to_string(&row).expect("serialize row");
            ndjson_buf.push_str(&line);
            ndjson_buf.push('\n');
        }
        assert!(ndjson_buf.len() <= MAX_BATCH_BYTES);
        let chunk = writer
            .push_batch(ndjson_buf.as_bytes())
            .expect("push_batch 1000 rows");
        assert!(chunk.is_empty());
        assert!(
            writer.peak_buffer_bytes() <= MAX_WRITER_BUFFER_BYTES,
            "peak buffer {} exceeded 1.58 MiB ({MAX_WRITER_BUFFER_BYTES})",
            writer.peak_buffer_bytes()
        );
    }

    // Append final SUBTOTAL(9, ...) summary row (rows 2..=200001).
    let summary_row = XlsxRow {
        cells: vec![
            XlsxCell::Text {
                value: "Итого ОСВ".to_owned(),
            },
            XlsxCell::Empty,
            XlsxCell::Subtotal9 {
                start_row: 2,
                end_row: 200_001,
                cached_minor: expected_total_dt,
            },
            XlsxCell::Subtotal9 {
                start_row: 2,
                end_row: 200_001,
                cached_minor: expected_total_kt,
            },
        ],
        outline_level: None,
        is_summary: true,
    };
    let summary_line = format!("{}\n", serde_json::to_string(&summary_row).unwrap());
    writer
        .push_batch(summary_line.as_bytes())
        .expect("push subtotal summary row");

    let (final_chunk, stats) = writer.finish().expect("finish 200k workbook");
    assert!(final_chunk.is_empty());
    assert_eq!(stats.rows_written, 200_001);
    assert!(
        stats.peak_buffer_bytes <= MAX_WRITER_BUFFER_BYTES,
        "final peak buffer {} > 1.58 MiB ({MAX_WRITER_BUFFER_BYTES})",
        stats.peak_buffer_bytes
    );

    // Inspect raw ZIP64 framing: Local File Header (Version Needed = 45, GPBF = 0x0008,
    // 0xFFFF_FFFF sizes + 20-byte 0x0001 Zip64 Extra Field), 24-byte ZIP64 Data Descriptor
    // (0x08074b50, crc32, u64 compressed_size, u64 uncompressed_size), and Central Directory
    // 28-byte 0x0001 Zip64 Extra Field.
    let raw_bytes = std::fs::read(&out_path).expect("read generated xlsx");
    let sheet_name_bytes = b"xl/worksheets/sheet1.xml";
    let mut lfh_pos = None;
    let mut cd_pos = None;
    let mut search_from = 0usize;
    while let Some(rel) = find_subslice(&raw_bytes[search_from..], sheet_name_bytes) {
        let name_idx = search_from + rel;
        if name_idx >= 30
            && raw_bytes[name_idx - 30..name_idx - 26] == 0x0403_4b50_u32.to_le_bytes()
        {
            lfh_pos = Some(name_idx - 30);
        } else if name_idx >= 46
            && raw_bytes[name_idx - 46..name_idx - 42] == 0x0201_4b50_u32.to_le_bytes()
        {
            cd_pos = Some(name_idx - 46);
        }
        search_from = name_idx + sheet_name_bytes.len();
    }
    let lfh_offset = lfh_pos.expect("sheet1.xml Local File Header must exist");
    assert_eq!(
        u16::from_le_bytes(
            raw_bytes[lfh_offset + 4..lfh_offset + 6]
                .try_into()
                .unwrap()
        ),
        45
    );
    assert_eq!(
        u16::from_le_bytes(
            raw_bytes[lfh_offset + 6..lfh_offset + 8]
                .try_into()
                .unwrap()
        ),
        0x0008
    );
    assert_eq!(
        u32::from_le_bytes(
            raw_bytes[lfh_offset + 18..lfh_offset + 22]
                .try_into()
                .unwrap()
        ),
        u32::MAX
    );
    assert_eq!(
        u32::from_le_bytes(
            raw_bytes[lfh_offset + 22..lfh_offset + 26]
                .try_into()
                .unwrap()
        ),
        u32::MAX
    );
    let lfh_extra_len = u16::from_le_bytes(
        raw_bytes[lfh_offset + 28..lfh_offset + 30]
            .try_into()
            .unwrap(),
    );
    assert_eq!(lfh_extra_len, 20);
    let lfh_extra_start = lfh_offset + 30 + sheet_name_bytes.len();
    assert_eq!(
        u16::from_le_bytes(
            raw_bytes[lfh_extra_start..lfh_extra_start + 2]
                .try_into()
                .unwrap()
        ),
        0x0001
    );
    assert_eq!(
        u16::from_le_bytes(
            raw_bytes[lfh_extra_start + 2..lfh_extra_start + 4]
                .try_into()
                .unwrap()
        ),
        16
    );
    assert_eq!(
        u64::from_le_bytes(
            raw_bytes[lfh_extra_start + 4..lfh_extra_start + 12]
                .try_into()
                .unwrap()
        ),
        0
    );
    assert_eq!(
        u64::from_le_bytes(
            raw_bytes[lfh_extra_start + 12..lfh_extra_start + 20]
                .try_into()
                .unwrap()
        ),
        0
    );

    let dd_sig = 0x0807_4b50_u32.to_le_bytes();
    let dd_pos = find_subslice(&raw_bytes, &dd_sig)
        .expect("24-byte ZIP64 Data Descriptor 0x08074b50 must exist");
    let dd_compressed = u64::from_le_bytes(raw_bytes[dd_pos + 8..dd_pos + 16].try_into().unwrap());
    let dd_uncompressed =
        u64::from_le_bytes(raw_bytes[dd_pos + 16..dd_pos + 24].try_into().unwrap());
    assert_eq!(dd_compressed, stats.compressed_sheet_bytes);
    assert_eq!(dd_uncompressed, stats.uncompressed_sheet_bytes);

    let cd_offset = cd_pos.expect("sheet1.xml Central Directory header must exist");
    assert_eq!(
        u32::from_le_bytes(
            raw_bytes[cd_offset + 20..cd_offset + 24]
                .try_into()
                .unwrap()
        ),
        u32::MAX
    );
    assert_eq!(
        u32::from_le_bytes(
            raw_bytes[cd_offset + 24..cd_offset + 28]
                .try_into()
                .unwrap()
        ),
        u32::MAX
    );
    assert_eq!(
        u16::from_le_bytes(
            raw_bytes[cd_offset + 30..cd_offset + 32]
                .try_into()
                .unwrap()
        ),
        28
    );
    assert_eq!(
        u32::from_le_bytes(
            raw_bytes[cd_offset + 42..cd_offset + 46]
                .try_into()
                .unwrap()
        ),
        u32::MAX
    );
    let cd_extra_start = cd_offset + 46 + sheet_name_bytes.len();
    assert_eq!(
        u16::from_le_bytes(
            raw_bytes[cd_extra_start..cd_extra_start + 2]
                .try_into()
                .unwrap()
        ),
        0x0001
    );
    assert_eq!(
        u16::from_le_bytes(
            raw_bytes[cd_extra_start + 2..cd_extra_start + 4]
                .try_into()
                .unwrap()
        ),
        24
    );
    assert_eq!(
        u64::from_le_bytes(
            raw_bytes[cd_extra_start + 4..cd_extra_start + 12]
                .try_into()
                .unwrap()
        ),
        stats.uncompressed_sheet_bytes
    );
    assert_eq!(
        u64::from_le_bytes(
            raw_bytes[cd_extra_start + 12..cd_extra_start + 20]
                .try_into()
                .unwrap()
        ),
        stats.compressed_sheet_bytes
    );
    assert_eq!(
        u64::from_le_bytes(
            raw_bytes[cd_extra_start + 20..cd_extra_start + 28]
                .try_into()
                .unwrap()
        ),
        u64::try_from(lfh_offset).unwrap()
    );

    // Inspect sheet1.xml via ZipArchive to verify outlinePr + SUBTOTAL(9, ...).
    {
        let file = File::open(&out_path).expect("open xlsx as zip");
        let mut archive = ZipArchive::new(file).expect("ZipArchive must parse ZIP64");
        let mut sheet_xml = String::new();
        archive
            .by_name("xl/worksheets/sheet1.xml")
            .expect("sheet1.xml entry")
            .read_to_string(&mut sheet_xml)
            .expect("read sheet1.xml");
        assert!(sheet_xml.contains(r#"<outlinePr summaryBelow="0" summaryRight="0"/>"#));
        assert!(sheet_xml.contains("<f>SUBTOTAL(9,C2:C200001)</f>"));
        assert!(sheet_xml.contains("<f>SUBTOTAL(9,D2:D200001)</f>"));
    }

    // Round-trip read all 200,000 rows + header + subtotal through calamine =0.26.1.
    let mut wb: Xlsx<_> = calamine::open_workbook(&out_path).expect("calamine open_workbook");
    let range = wb
        .worksheet_range("ОСВ 200к")
        .expect("calamine read ОСВ 200к");
    assert_eq!(range.height(), 200_002);

    let mut parsed_dt_sum_cents: i64 = 0;
    let mut parsed_kt_sum_cents: i64 = 0;
    for r in 1..=200_000 {
        let seq = u64::try_from(r).unwrap();
        let expected_dt =
            i64::try_from((seq % 9_999) + 1).unwrap() * 100 + i64::try_from(seq % 100).unwrap();
        let expected_kt = -expected_dt;

        let dt_cell = range.get((r, 2)).expect("dt cell");
        let kt_cell = range.get((r, 3)).expect("kt cell");

        match dt_cell {
            Data::Float(v) => {
                assert_eq!(
                    format!("{v:.2}"),
                    format_minor_kopecks(expected_dt),
                    "row {r} dt mismatch"
                );
                parsed_dt_sum_cents += expected_dt;
            }
            other => panic!("unexpected dt cell at row {r}: {other:?}"),
        }
        match kt_cell {
            Data::Float(v) => {
                assert_eq!(
                    format!("{v:.2}"),
                    format_minor_kopecks(expected_kt),
                    "row {r} kt mismatch"
                );
                parsed_kt_sum_cents += expected_kt;
            }
            other => panic!("unexpected kt cell at row {r}: {other:?}"),
        }
    }
    assert_eq!(parsed_dt_sum_cents, expected_total_dt);
    assert_eq!(parsed_kt_sum_cents, expected_total_kt);

    let _ = std::fs::remove_file(&out_path);
}

#[test]
fn abort_unlinks_partial_file_on_disk() {
    let out_path = unique_temp_xlsx_path("abort");
    let spec_jcs = make_osv_spec(OverflowPolicy::FailClosed);

    let (mut writer, _) =
        AifinaRsXlsxWriter::begin(&spec_jcs, Some(&out_path)).expect("begin writer");
    let row = XlsxRow {
        cells: vec![
            XlsxCell::Text {
                value: "60.01".to_owned(),
            },
            XlsxCell::Text {
                value: "Тест".to_owned(),
            },
            XlsxCell::MoneyMinor { minor: 100 },
            XlsxCell::MoneyMinor { minor: -100 },
        ],
        outline_level: None,
        is_summary: false,
    };
    let batch = format!("{}\n", serde_json::to_string(&row).unwrap());
    writer.push_batch(batch.as_bytes()).expect("push batch");
    assert!(out_path.exists(), "partial file must exist before abort()");

    writer.abort();
    assert!(
        !out_path.exists(),
        "abort() must unlink partial output file"
    );

    // Early Drop (e.g. `?` return on push_batch error) must also unlink partial output file.
    let drop_path = unique_temp_xlsx_path("drop_cleanup");
    {
        let (mut drop_writer, _) =
            AifinaRsXlsxWriter::begin(&spec_jcs, Some(&drop_path)).expect("begin drop writer");
        drop_writer
            .push_batch(batch.as_bytes())
            .expect("push batch");
        assert!(drop_path.exists(), "partial file must exist before drop");
    }
    assert!(
        !drop_path.exists(),
        "Drop must unlink partial output file when finish() was not called"
    );
}

#[test]
fn signed_kopeck_vectors_ieee754_guard_and_inline_str_exact_policy() {
    // Verify exact unsigned_abs() decimal decomposition on all mandatory vectors.
    let expected = [
        (-101_i64, "-1.01"),
        (-100_i64, "-1.00"),
        (-99_i64, "-0.99"),
        (-1_i64, "-0.01"),
        (0_i64, "0.00"),
        (1_i64, "0.01"),
        (99_i64, "0.99"),
        (100_i64, "1.00"),
        (101_i64, "1.01"),
        (999_999_999_999_999_i64, "9999999999999.99"),
        (-999_999_999_999_999_i64, "-9999999999999.99"),
        (i64::MIN, "-92233720368547758.08"),
    ];
    for (minor, expected_str) in expected {
        assert_eq!(format_minor_kopecks(minor), expected_str);
    }

    // In-memory stream for boundary values <= 10^15 - 1.
    let spec_fail_closed = make_osv_spec(OverflowPolicy::FailClosed);
    let (mut writer, mut archive_bytes) =
        AifinaRsXlsxWriter::begin(&spec_fail_closed, None).expect("begin memory writer");

    for (minor, _) in expected.iter().take(11) {
        let row = XlsxRow {
            cells: vec![
                XlsxCell::Text {
                    value: "vec".to_owned(),
                },
                XlsxCell::Text {
                    value: format!("{minor}"),
                },
                XlsxCell::MoneyMinor { minor: *minor },
                XlsxCell::MoneyMinor { minor: 0 },
            ],
            outline_level: None,
            is_summary: false,
        };
        let line = format!("{}\n", serde_json::to_string(&row).unwrap());
        archive_bytes.extend_from_slice(&writer.push_batch(line.as_bytes()).unwrap());
    }
    let (final_chunk, _) = writer.finish().unwrap();
    archive_bytes.extend_from_slice(&final_chunk);

    // Check values in raw sheet1.xml inside memory ZIP64.
    {
        let mut zip = ZipArchive::new(Cursor::new(&archive_bytes)).expect("in-memory ZIP64");
        let mut sheet_xml = String::new();
        zip.by_name("xl/worksheets/sheet1.xml")
            .unwrap()
            .read_to_string(&mut sheet_xml)
            .unwrap();
        assert!(sheet_xml.contains("<v>-0.01</v>"));
        assert!(sheet_xml.contains("<v>-0.99</v>"));
        assert!(sheet_xml.contains("<v>-1.01</v>"));
        assert!(sheet_xml.contains("<v>9999999999999.99</v>"));
        assert!(sheet_xml.contains("<v>-9999999999999.99</v>"));
    }

    // FailClosed rejects 1_000_000_000_000_000 and i64::MIN with AIFINA_RS_ERR_XLSX_LIMIT_EXCEEDED (23).
    for overflow_val in [1_000_000_000_000_000_i64, i64::MIN] {
        let (mut w_fail, _) = AifinaRsXlsxWriter::begin(&spec_fail_closed, None).unwrap();
        let bad_row = XlsxRow {
            cells: vec![
                XlsxCell::Text {
                    value: "overflow".to_owned(),
                },
                XlsxCell::Empty,
                XlsxCell::MoneyMinor {
                    minor: overflow_val,
                },
                XlsxCell::Empty,
            ],
            outline_level: None,
            is_summary: false,
        };
        let line = format!("{}\n", serde_json::to_string(&bad_row).unwrap());
        let err = w_fail
            .push_batch(line.as_bytes())
            .expect_err("must reject > 10^15 - 1 under FailClosed");
        assert!(matches!(err, RenderError::XlsxLimitExceeded(_)));
        assert_eq!(err.ffi_status_code(), 23);
    }

    // InlineStrExact serializes i64::MIN in MoneyMinor and Subtotal9 into exact string nodes
    // "-92233720368547758.08" without numeric `<v>`.
    let spec_exact = make_osv_spec(OverflowPolicy::InlineStrExact);
    let (mut w_exact, mut exact_zip) = AifinaRsXlsxWriter::begin(&spec_exact, None).unwrap();
    let min_row = XlsxRow {
        cells: vec![
            XlsxCell::Text {
                value: "i64_min".to_owned(),
            },
            XlsxCell::Empty,
            XlsxCell::MoneyMinor { minor: i64::MIN },
            XlsxCell::Subtotal9 {
                start_row: 2,
                end_row: 2,
                cached_minor: i64::MIN,
            },
        ],
        outline_level: None,
        is_summary: false,
    };
    let line = format!("{}\n", serde_json::to_string(&min_row).unwrap());
    exact_zip.extend_from_slice(&w_exact.push_batch(line.as_bytes()).unwrap());
    let (tail, _) = w_exact.finish().unwrap();
    exact_zip.extend_from_slice(&tail);

    {
        let mut zip = ZipArchive::new(Cursor::new(&exact_zip)).expect("exact memory ZIP64");
        let mut sheet_xml = String::new();
        zip.by_name("xl/worksheets/sheet1.xml")
            .unwrap()
            .read_to_string(&mut sheet_xml)
            .unwrap();
        assert!(
            !sheet_xml.contains("<v>-92233720368547758.08</v>"),
            "Subtotal9 overflow under InlineStrExact must not emit numeric <v>"
        );
    }

    let mut wb: Xlsx<_> = calamine::Reader::new(Cursor::new(exact_zip)).expect("calamine memory");
    let range = wb.worksheet_range("ОСВ 200к").unwrap();
    assert_eq!(
        range.get((1, 2)),
        Some(&Data::String("-92233720368547758.08".to_owned()))
    );
    assert_eq!(
        range.get((1, 3)),
        Some(&Data::String("-92233720368547758.08".to_owned()))
    );
}

#[test]
fn formula_injection_neutralized_as_inline_str_and_batch_limits_enforced() {
    let spec_jcs = make_osv_spec(OverflowPolicy::FailClosed);
    let (mut writer, mut zip_bytes) = AifinaRsXlsxWriter::begin(&spec_jcs, None).unwrap();

    let payload_row = XlsxRow {
        cells: vec![
            XlsxCell::Text {
                value: "=CMD|' /C calc'!A0".to_owned(),
            },
            XlsxCell::Text {
                value: "+SUM(A1:A2)".to_owned(),
            },
            XlsxCell::MoneyMinor { minor: 500 },
            XlsxCell::MoneyMinor { minor: 0 },
        ],
        outline_level: None,
        is_summary: false,
    };
    let line = format!("{}\n", serde_json::to_string(&payload_row).unwrap());
    zip_bytes.extend_from_slice(&writer.push_batch(line.as_bytes()).unwrap());

    // Batch > MAX_BATCH_BYTES (256 KiB) must be rejected with status 23.
    let oversized = vec![b' '; MAX_BATCH_BYTES + 1];
    let err_bytes = writer
        .push_batch(&oversized)
        .expect_err("oversized batch must fail");
    assert_eq!(err_bytes.ffi_status_code(), 23);

    // Batch > MAX_BATCH_ROWS (1,000) must be rejected with status 23.
    let tiny_row = r#"{"cells":[{"type":"empty"}]}"#;
    let mut too_many = String::new();
    for _ in 0..=MAX_BATCH_ROWS {
        too_many.push_str(tiny_row);
        too_many.push('\n');
    }
    let err_rows = writer
        .push_batch(too_many.as_bytes())
        .expect_err("1001 rows in batch must fail");
    assert_eq!(err_rows.ffi_status_code(), 23);

    let (tail, _) = writer.finish().unwrap();
    zip_bytes.extend_from_slice(&tail);

    let mut archive = ZipArchive::new(Cursor::new(&zip_bytes)).unwrap();
    let mut sheet_xml = String::new();
    archive
        .by_name("xl/worksheets/sheet1.xml")
        .unwrap()
        .read_to_string(&mut sheet_xml)
        .unwrap();

    assert!(!sheet_xml.contains("<f>"), "no formula element <f> allowed");
    assert!(sheet_xml.contains(r#"t="inlineStr""#));
    assert!(sheet_xml.contains("&apos;=CMD|&apos; /C calc&apos;!A0"));
    assert!(sheet_xml.contains("&apos;+SUM(A1:A2)"));

    let mut wb: Xlsx<_> = calamine::Reader::new(Cursor::new(&zip_bytes)).expect("calamine memory");
    let range = wb.worksheet_range("ОСВ 200к").unwrap();
    assert_eq!(
        range.get((1, 0)),
        Some(&Data::String("'=CMD|' /C calc'!A0".to_owned()))
    );
    assert_eq!(
        range.get((1, 1)),
        Some(&Data::String("'+SUM(A1:A2)".to_owned()))
    );
}
