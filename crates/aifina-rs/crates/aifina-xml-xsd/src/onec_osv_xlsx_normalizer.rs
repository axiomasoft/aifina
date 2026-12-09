//! Normalize the two-level debit/credit headings of a 1C trial balance workbook.
use std::collections::BTreeMap;

use crate::encoding_1c::parse_decimal_to_minor_i64;
use crate::{CalamineParseOptions, CellValue, ParsedRow, XmlXsdError, parse_calamine_bytes};

/// One trial balance line in exact minor units, in opening, turnover and closing order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OsvSheetRow {
    /// Donor chart account.
    pub account: String,
    /// Three pairs of debit and credit minor amounts.
    pub balances: [[i64; 2]; 3],
}

fn invalid(message: &str) -> XmlXsdError {
    XmlXsdError::InvalidInput(message.into())
}

fn label(cell: &CellValue) -> &str {
    match cell {
        CellValue::Text { value } => value.trim(),
        _ => "",
    }
}

fn section(label: &str) -> Option<usize> {
    let label = label.to_lowercase();
    if label.contains("начал") || label.contains("opening") {
        Some(0)
    } else if label.starts_with("обороты") || label.contains("turnover") {
        Some(1)
    } else if label.contains("конец") || label.contains("closing") {
        Some(2)
    } else {
        None
    }
}

fn amount(cell: &CellValue) -> Result<i64, XmlXsdError> {
    match cell {
        CellValue::Empty => Ok(0),
        CellValue::Int { value } => value
            .checked_mul(100)
            .ok_or_else(|| invalid("OSV amount overflow")),
        CellValue::Decimal {
            minor_units_i64: Some(value),
            ..
        } => Ok(*value),
        CellValue::Text { value } if value.trim().is_empty() => Ok(0),
        CellValue::Text { value } => {
            parse_decimal_to_minor_i64(&value.replace([' ', '\u{a0}'], ""))
        }
        _ => Err(invalid("invalid OSV amount or fractional minor unit")),
    }
}

fn parse_sheet(rows: &[ParsedRow], out: &mut Vec<OsvSheetRow>) -> Result<bool, XmlXsdError> {
    let mut account_col = None;
    let mut sections = BTreeMap::new();
    let mut columns = BTreeMap::new();
    let mut header_complete = false;
    for row in rows {
        if row.cells.is_empty() {
            continue;
        }
        if !header_complete {
            let is_account = |v: &CellValue| {
                matches!(
                    label(v).to_lowercase().as_str(),
                    "счет" | "счёт" | "счет, субсчета" | "account"
                )
            };
            if account_col.is_none() {
                account_col = row
                    .cells
                    .iter()
                    .find(|c| is_account(&c.value))
                    .map(|c| c.col);
                if account_col.is_none() {
                    continue;
                }
            }
            for cell in &row.cells {
                let name = label(&cell.value).to_lowercase();
                if let Some(group) = section(&name) {
                    sections.insert(cell.col, group);
                } else if let Some(&group) = sections.get(&cell.col) {
                    let side = match name.as_str() {
                        "дебет" | "дт" | "debit" => 0,
                        "кредит" | "кт" | "credit" => 1,
                        _ => continue,
                    };
                    if columns.values().any(|pair| *pair == (group, side)) {
                        return Err(invalid("duplicate OSV balance column"));
                    }
                    columns.insert(cell.col, (group, side));
                }
            }
            if !columns.is_empty() {
                if account_col.is_none()
                    || columns.len() != sections.len()
                    || (0..3)
                        .any(|g| columns.values().filter(|(group, _)| *group == g).count() == 1)
                {
                    return Err(invalid("incomplete OSV header"));
                }
                header_complete = true;
            }
            continue;
        }
        let Some(cell) = row.cells.iter().find(|c| Some(c.col) == account_col) else {
            return Err(invalid("missing OSV account"));
        };
        let account = match &cell.value {
            CellValue::Text { value } => value.trim().to_owned(),
            CellValue::Int { value } => value.to_string(),
            CellValue::Decimal { decimal_str, .. } => decimal_str.clone(),
            _ => return Err(invalid("invalid OSV account")),
        };
        if matches!(
            account.trim_end_matches(':').to_lowercase().as_str(),
            "итого" | "total"
        ) {
            continue;
        }
        if account.is_empty() || !account.chars().all(|c| c.is_alphanumeric() || c == '.') {
            return Err(invalid("invalid OSV account code"));
        }
        let mut line = OsvSheetRow {
            account,
            ..Default::default()
        };
        for cell in &row.cells {
            if let Some(&(group, side)) = columns.get(&cell.col) {
                line.balances[group][side] = amount(&cell.value)?;
            }
        }
        out.push(line);
    }
    Ok(header_complete)
}

/// Parse bounded OOXML sheets with expanded merged cells and exact numeric tokens.
pub fn normalize_osv_xlsx(bytes: &[u8]) -> Result<Vec<OsvSheetRow>, XmlXsdError> {
    if !bytes.starts_with(b"PK\x03\x04") {
        return Err(invalid("expected XLSX container"));
    }
    if bytes.len() as u64 > crate::DEFAULT_MAX_UNPACKED_BYTES {
        return Err(invalid("XLSX exceeds input byte ceiling"));
    }
    let archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|_| invalid("invalid XLSX archive"))?;
    if archive.index_for_name("xl/workbook.xml").is_none() {
        crate::inspect_zip_archive(bytes, &crate::ZipGuardPolicy::spreadsheet_strict())?;
        return Err(invalid("expected OOXML workbook"));
    }
    let book = parse_calamine_bytes(bytes, &CalamineParseOptions::default())?;
    let mut out = Vec::new();
    let mut found = false;
    for sheet in book.sheets {
        found |= parse_sheet(&sheet.rows, &mut out)?;
    }
    if !found {
        return Err(invalid("missing OSV header"));
    }
    Ok(out)
}
