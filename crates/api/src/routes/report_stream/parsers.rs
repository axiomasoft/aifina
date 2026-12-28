//! Independent PDF (`pdftotext`) and XLSX (`calamine`) parsers for K15 export tests.
use calamine::{Reader, Xlsx};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Cursor, Read, Seek, SeekFrom},
    process::Command,
};

#[derive(Debug, Eq, PartialEq)]
pub(super) struct ParsedOsvRow {
    pub(super) account_id: String,
    pub(super) sort_key: Option<String>,
    pub(super) off_balance: bool,
    pub(super) currency: String,
    pub(super) period: String,
    pub(super) opening_dr: i128,
    pub(super) opening_cr: i128,
    pub(super) turnover_dr: i128,
    pub(super) turnover_cr: i128,
    pub(super) closing_dr: i128,
    pub(super) closing_cr: i128,
}

pub(super) fn read_all(mut file: File) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn parse_minor_decimal(raw: &str) -> Result<i128, Box<dyn std::error::Error>> {
    let s = raw.trim();
    let (whole, frac) = s.split_once('.').unwrap_or((s, "0"));
    let sign = if whole.starts_with('-') {
        -1i128
    } else {
        1i128
    };
    let w: i128 = whole.trim_start_matches('-').parse()?;
    let f_str = format!("{frac:0<2}");
    let f: i128 = f_str[..2].parse()?;
    Ok(sign * (w * 100 + f))
}

fn build_parsed_row(
    fields: BTreeMap<String, String>,
    expect_sort_key: bool,
) -> Result<ParsedOsvRow, Box<dyn std::error::Error>> {
    let get = |k: &str| {
        fields
            .get(k)
            .cloned()
            .ok_or_else(|| format!("missing field {k} in parsed OSV row"))
    };
    let sort_key = if expect_sort_key {
        Some(get("sortKey")?)
    } else {
        None
    };
    let off_balance = get("offBalance")?.parse::<bool>()?;
    Ok(ParsedOsvRow {
        account_id: get("accountId")?,
        sort_key,
        off_balance,
        currency: "RUB".to_owned(),
        period: get("period")?,
        opening_dr: parse_minor_decimal(&get("openingDr (RUB)")?)?,
        opening_cr: parse_minor_decimal(&get("openingCr (RUB)")?)?,
        turnover_dr: parse_minor_decimal(&get("turnoverDr (RUB)")?)?,
        turnover_cr: parse_minor_decimal(&get("turnoverCr (RUB)")?)?,
        closing_dr: parse_minor_decimal(&get("closingDr (RUB)")?)?,
        closing_cr: parse_minor_decimal(&get("closingCr (RUB)")?)?,
    })
}

pub(super) fn parse_pdf_osv_rows(
    pdf_bytes: &[u8],
    expected_pin: &str,
    expect_sort_key: bool,
) -> Result<Vec<ParsedOsvRow>, Box<dyn std::error::Error>> {
    assert!(pdf_bytes.starts_with(b"%PDF-"));
    let tmp_pdf = tempfile::NamedTempFile::new()?;
    std::fs::write(tmp_pdf.path(), pdf_bytes)?;
    let output = Command::new("pdftotext")
        .args([tmp_pdf.path().to_str().ok_or("path")?, "-"])
        .output()?;
    assert!(output.status.success(), "pdftotext failed");
    let text = String::from_utf8(output.stdout)?;
    let headers: &[&str] = if expect_sort_key {
        &[
            "accountId",
            "closingCr (RUB)",
            "closingDr (RUB)",
            "offBalance",
            "openingCr (RUB)",
            "openingDr (RUB)",
            "period",
            "sortKey",
            "turnoverCr (RUB)",
            "turnoverDr (RUB)",
            "warning",
        ]
    } else {
        &[
            "accountId",
            "closingCr (RUB)",
            "closingDr (RUB)",
            "offBalance",
            "openingCr (RUB)",
            "openingDr (RUB)",
            "period",
            "turnoverCr (RUB)",
            "turnoverDr (RUB)",
            "warning",
        ]
    };
    let mut seen_wm = false;
    let expected_len = if expect_sort_key { 11 } else { 10 };
    assert_eq!(
        headers.len(),
        expected_len,
        "unexpected XLSX columns: {headers:?}"
    );
    let mut rows = Vec::new();
    let mut current: BTreeMap<String, String> = BTreeMap::new();
    let mut active_key: Option<&'static str> = None;
    for (page_idx, page) in text.split('\x0c').enumerate() {
        let mut lines: Vec<&str> = page
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() {
            continue;
        }
        let expected_page = (page_idx + 1).to_string();
        if lines.last() == Some(&expected_page.as_str()) {
            lines.pop();
        }
        for mut line in lines {
            if let Some(after_wm) = line.strip_prefix("Journal watermark:") {
                let trimmed = after_wm.trim_start();
                let (wm, rest) = trimmed
                    .split_once(char::is_whitespace)
                    .unwrap_or((trimmed, ""));
                assert_eq!(wm, expected_pin);
                seen_wm = true;
                line = rest.trim();
                if line.is_empty() {
                    continue;
                }
            }
            if !seen_wm {
                continue;
            }
            let matched = headers.iter().find_map(|h| {
                let prefix = format!("{h}:");
                line.strip_prefix(&prefix).map(|v| (*h, v.trim()))
            });
            if let Some((h, val)) = matched {
                if h == "accountId" && !current.is_empty() {
                    rows.push(build_parsed_row(
                        std::mem::take(&mut current),
                        expect_sort_key,
                    )?);
                }
                let static_h = headers.iter().copied().find(|k| *k == h).ok_or("header")?;
                current.insert(static_h.to_owned(), val.to_owned());
                active_key = Some(static_h);
            } else if let Some(prev) = active_key {
                current.entry(prev.to_owned()).or_default().push_str(line);
            }
        }
    }
    assert!(seen_wm, "PDF missing Journal watermark line");
    if !current.is_empty() {
        rows.push(build_parsed_row(current, expect_sort_key)?);
    }
    Ok(rows)
}

pub(super) fn parse_xlsx_osv_rows(
    xlsx_bytes: &[u8],
    expect_sort_key: bool,
) -> Result<Vec<ParsedOsvRow>, Box<dyn std::error::Error>> {
    assert!(xlsx_bytes.starts_with(b"PK"));
    let mut book = Xlsx::new(Cursor::new(xlsx_bytes))?;
    let sheet = book.worksheet_range("OSV")?;
    let headers: Vec<String> = sheet
        .rows()
        .next()
        .ok_or("missing header row")?
        .iter()
        .map(ToString::to_string)
        .collect();
    let expected_len = if expect_sort_key { 11 } else { 10 };
    assert_eq!(
        headers.len(),
        expected_len,
        "unexpected XLSX columns: {headers:?}"
    );
    let mut rows = Vec::new();
    for data in sheet.rows().skip(1) {
        let mut fields = BTreeMap::new();
        for (h, cell) in headers.iter().zip(data.iter()) {
            fields.insert(h.clone(), cell.to_string());
        }
        rows.push(build_parsed_row(fields, expect_sort_key)?);
    }
    Ok(rows)
}
