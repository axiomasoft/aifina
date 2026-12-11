//! End-to-end tests for thin `rust_xlsxwriter =0.105.0` (`constant_memory`) `.xlsx` export
//! (`aifina-render`, Wave 0 Reuse First):
//! - Signed kopeck decomposition (`-101..101`, `±(10^15-1)`, `i64::MIN`)
//! - IEEE-754 `10^15 - 1` mantissa precision barrier (`1_000_000_000_000_000` & `i64::MIN` -> status 23)
//! - Formula injection neutralization (`=`, `+`, `-`, `@`, `\t`, `\r` -> single-quote prefixed)
//! - Linux `statfs` disk-backed `TMPDIR` assertion (rejecting `/dev/shm` `tmpfs`!)
//! - 2,000-row streaming constant-memory write + `calamine 0.39` round-trip verification.

use std::io::Cursor;
use std::path::PathBuf;

use aifina_render::{
    AIFINA_RS_ERR_XLSX_LIMIT_EXCEEDED, MAX_SAFE_EXCEL_MINOR, RenderError, XlsxCell,
    assert_disk_backed_tmpdir, format_minor_kopecks, sanitize_formula_text,
    write_xlsx_constant_memory,
};
use calamine::{Data, Reader, Xlsx};

#[test]
fn signed_kopeck_vectors_and_formula_injection_sanitizer() {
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
        (MAX_SAFE_EXCEL_MINOR, "9999999999999.99"),
        (-MAX_SAFE_EXCEL_MINOR, "-9999999999999.99"),
        (i64::MIN, "-92233720368547758.08"),
    ];
    for (minor, expected_str) in expected {
        assert_eq!(format_minor_kopecks(minor), expected_str);
    }

    assert_eq!(sanitize_formula_text("=SUM(A1:A2)"), "'=SUM(A1:A2)");
    assert_eq!(sanitize_formula_text("+1+1"), "'+1+1");
    assert_eq!(sanitize_formula_text("-cmd"), "'-cmd");
    assert_eq!(sanitize_formula_text("@evil"), "'@evil");
    assert_eq!(sanitize_formula_text("\t=1"), "'\t=1");
    assert_eq!(sanitize_formula_text("\r=1"), "'\r=1");
    assert_eq!(sanitize_formula_text("ООО Ромашка"), "ООО Ромашка");
}

#[test]
fn constant_memory_xlsx_export_calamine_roundtrip_and_ieee754_guard() -> Result<(), String> {
    let headers: Vec<String> = ["Счёт", "Контрагент", "Сальдо Дт", "Оборот Кт"]
        .into_iter()
        .map(str::to_owned)
        .collect();

    let mut rows: Vec<Vec<XlsxCell>> = Vec::with_capacity(2_000);
    rows.push(vec![
        XlsxCell::Text {
            value: "=CMD|' /C calc'!A0".to_owned(),
        },
        XlsxCell::Text {
            value: "+SUM(A1:A2)".to_owned(),
        },
        XlsxCell::MoneyMinor {
            minor: MAX_SAFE_EXCEL_MINOR,
        },
        XlsxCell::MoneyMinor { minor: -1 },
    ]);
    for i in 1_i64..2_000 {
        let dt = i * 100 + (i % 100);
        rows.push(vec![
            XlsxCell::Text {
                value: "60.01".to_owned(),
            },
            XlsxCell::Text {
                value: format!("Контрагент #{i}"),
            },
            XlsxCell::MoneyMinor { minor: dt },
            XlsxCell::MoneyMinor { minor: -dt },
        ]);
    }

    let xlsx_bytes =
        write_xlsx_constant_memory("ОСВ", &headers, &rows, None).map_err(|e| e.to_string())?;
    assert!(!xlsx_bytes.is_empty());

    let mut wb: Xlsx<_> = Xlsx::new(Cursor::new(xlsx_bytes)).map_err(|e| e.to_string())?;
    let range = wb.worksheet_range("ОСВ").map_err(|e| e.to_string())?;
    assert_eq!(range.height(), 2_001);
    assert_eq!(
        range.get((1, 0)),
        Some(&Data::String("'=CMD|' /C calc'!A0".to_owned()))
    );
    assert_eq!(
        range.get((1, 1)),
        Some(&Data::String("'+SUM(A1:A2)".to_owned()))
    );
    match range.get((1, 2)) {
        Some(Data::Float(v)) => assert_eq!(format!("{v:.2}"), "9999999999999.99"),
        other => return Err(format!("expected Float for max safe money, got {other:?}")),
    }
    match range.get((1, 3)) {
        Some(Data::Float(v)) => assert_eq!(format!("{v:.2}"), "-0.01"),
        other => return Err(format!("expected Float for -0.01, got {other:?}")),
    }

    // IEEE-754 mantissa overflow (`10^15` and `i64::MIN`) MUST fail closed with status 23!
    let single_hdr = vec!["Сумма".to_owned()];
    for overflow_val in [MAX_SAFE_EXCEL_MINOR + 1, i64::MIN] {
        let bad_rows = vec![vec![XlsxCell::MoneyMinor {
            minor: overflow_val,
        }]];
        let err = write_xlsx_constant_memory("ОСВ", &single_hdr, &bad_rows, None)
            .err()
            .ok_or_else(|| "expected XlsxLimitExceeded on > 10^15 - 1".to_owned())?;
        assert!(matches!(err, RenderError::XlsxLimitExceeded(_)));
        assert_eq!(err.ffi_status_code(), AIFINA_RS_ERR_XLSX_LIMIT_EXCEEDED);
    }

    // Linux tmpfs check: `/dev/shm` is `tmpfs` on standard Linux hosts and must be rejected.
    #[cfg(target_os = "linux")]
    {
        let shm = PathBuf::from("/dev/shm");
        if shm.exists() {
            let err = assert_disk_backed_tmpdir(&shm)
                .err()
                .ok_or_else(|| "/dev/shm tmpfs must be rejected as XLSX tempdir".to_owned())?;
            assert_eq!(err.ffi_status_code(), AIFINA_RS_ERR_XLSX_LIMIT_EXCEEDED);
        }
    }

    Ok(())
}
