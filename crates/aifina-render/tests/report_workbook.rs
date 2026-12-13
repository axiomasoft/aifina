//! Independent calamine checks of the HTTP artifact or a local page stream.
use aifina_render::skd_pivot_xlsx::write_report_pages;
use calamine::{Reader, Xlsx};
use serde_json::json;
use std::io::Cursor;

#[test]
fn worksheet_cells_and_page_boundaries() -> Result<(), Box<dyn std::error::Error>> {
    let (bytes, n) = if let Some(path) = std::env::var_os("AIFINA_REPORT_READER_INPUT") {
        (std::fs::read(path)?, 250_000)
    } else {
        let row = |i, minor: &str| json!({"amount":{"minor":minor,"currency":"EUR"},"name":format!("=line-{i}"),"creditToken":"secret"});
        let mut buf = Vec::new();
        let first = (0..256)
            .map(|i| {
                row(
                    i,
                    match i {
                        0 => "-125",
                        255 => "999999999999999",
                        _ => "17",
                    },
                )
            })
            .collect();
        write_report_pages(
            "Report",
            first,
            std::iter::once(vec![row(256, "-999999999999999"), row(257, "17")]),
            &mut buf,
        )?;
        (buf, 258)
    };
    let mut book = Xlsx::new(Cursor::new(bytes))?;
    let sheet = book.worksheet_range("Report")?;
    assert_eq!(sheet.get_size(), (n + 1, 2));
    assert!(book.worksheet_formula("Report")?.is_empty());
    assert_eq!(sheet[(0, 0)].to_string(), "amount (EUR)");
    assert_eq!(sheet[(0, 1)].to_string(), "name");
    for i in 0..n {
        assert_eq!(sheet[(i + 1, 1)].to_string(), format!("'=line-{i}"));
        let expected = match i {
            0 => "-1.25",
            255 => "9999999999999.99",
            256 => "-9999999999999.99",
            _ => "0.17",
        };
        assert_eq!(sheet[(i + 1, 0)].to_string(), expected, "row {i}");
    }
    eprintln!("calamine verified {n} rows");
    Ok(())
}
