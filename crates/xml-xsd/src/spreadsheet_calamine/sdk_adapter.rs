//! Adapter delegating spreadsheet parsing to `axioma-xml-xsd` while preserving the public
//! `aifina-xml-xsd` contract and keeping `AfmigContainerInvalid` isolated to `.afmig` unpacking.

use erp_sdk_xml_xsd as sdk;

use super::{
    CalamineParseOptions, CellValue, ParsedCell, ParsedRow, ParsedSheet, ParsedSpreadsheet,
};
use crate::XmlXsdError;
use crate::zip_bomb_guard::ZipGuardPolicy;

pub(super) fn to_sdk_options(options: &CalamineParseOptions) -> sdk::CalamineParseOptions {
    sdk::CalamineParseOptions {
        sheet_name: options.sheet_name.clone(),
        max_rows: options.max_rows,
        max_cells: options.max_cells,
        expand_merged_cells: options.expand_merged_cells,
        forbid_macros: options.forbid_macros,
    }
}

pub(super) fn to_sdk_policy(policy: ZipGuardPolicy) -> sdk::ZipGuardPolicy {
    sdk::ZipGuardPolicy {
        max_unpacked_bytes: policy.max_unpacked_bytes,
        max_single_entry_bytes: policy.max_single_entry_bytes,
        max_compression_ratio: policy.max_compression_ratio,
        max_entries: policy.max_entries,
        forbid_macros: policy.forbid_macros,
    }
}

pub(super) fn from_sdk_error(err: sdk::XmlXsdError) -> XmlXsdError {
    match err {
        sdk::XmlXsdError::ZipBombOrPathTraversal(msg) => XmlXsdError::ZipBombOrPathTraversal(msg),
        sdk::XmlXsdError::XmlMalformedOrEncoding(msg) => XmlXsdError::XmlMalformedOrEncoding(msg),
        sdk::XmlXsdError::XsdSchemaViolation(msg) => XmlXsdError::XsdSchemaViolation(msg),
        sdk::XmlXsdError::InvalidInput(msg) => XmlXsdError::InvalidInput(msg),
    }
}

fn from_sdk_cell_value(value: sdk::CellValue) -> CellValue {
    match value {
        sdk::CellValue::Empty => CellValue::Empty,
        sdk::CellValue::Text { value } => CellValue::Text { value },
        sdk::CellValue::Int { value } => CellValue::Int { value },
        sdk::CellValue::Decimal {
            decimal_str,
            minor_units_i64,
        } => CellValue::Decimal {
            decimal_str,
            minor_units_i64,
        },
        sdk::CellValue::Bool { value } => CellValue::Bool { value },
    }
}

fn from_sdk_spreadsheet(parsed: sdk::ParsedSpreadsheet) -> ParsedSpreadsheet {
    ParsedSpreadsheet {
        total_rows: parsed.total_rows,
        total_cells: parsed.total_cells,
        sheets: parsed
            .sheets
            .into_iter()
            .map(|sheet| ParsedSheet {
                name: sheet.name,
                row_count: sheet.row_count,
                rows: sheet
                    .rows
                    .into_iter()
                    .map(|row| ParsedRow {
                        sheet: row.sheet,
                        row_index: row.row_index,
                        cells: row
                            .cells
                            .into_iter()
                            .map(|cell| ParsedCell {
                                col: cell.col,
                                value: from_sdk_cell_value(cell.value),
                            })
                            .collect(),
                    })
                    .collect(),
            })
            .collect(),
    }
}

pub(super) fn parse_calamine_bounded_sdk(
    workbook_bytes: &[u8],
    options: &CalamineParseOptions,
    policy: ZipGuardPolicy,
) -> Result<ParsedSpreadsheet, XmlXsdError> {
    let parsed = sdk::spreadsheet_calamine::parse_calamine_bounded(
        workbook_bytes,
        &to_sdk_options(options),
        to_sdk_policy(policy),
    )
    .map_err(from_sdk_error)?;
    Ok(from_sdk_spreadsheet(parsed))
}

pub(super) fn parse_calamine_to_ndjson_sdk(
    workbook_bytes: &[u8],
    options: &CalamineParseOptions,
) -> Result<String, XmlXsdError> {
    sdk::spreadsheet_calamine::parse_calamine_to_ndjson(workbook_bytes, &to_sdk_options(options))
        .map_err(from_sdk_error)
}
