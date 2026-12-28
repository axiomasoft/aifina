use super::*;

/// Converts a `calamine::Data` cell (used for legacy `.xls` / `.ods` formats) into exact
/// `CellValue` using `rust_decimal` (zero float arithmetic).
pub(super) fn convert_cell(cell: &Data) -> Result<CellValue, XmlXsdError> {
    match cell {
        Data::Empty => Ok(CellValue::Empty),
        Data::String(s) => Ok(CellValue::Text { value: s.clone() }),
        Data::Int(v) => Ok(CellValue::Int { value: *v }),
        Data::Bool(b) => Ok(CellValue::Bool { value: *b }),
        Data::Float(f) => {
            if !f.is_finite() {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "non-finite numeric cell in spreadsheet".to_owned(),
                ));
            }
            let dec = Decimal::try_from(*f).map_err(|err| {
                XmlXsdError::XmlMalformedOrEncoding(format!(
                    "failed to convert numeric cell to Decimal: {err}"
                ))
            })?;
            Ok(decimal_to_cell_value(dec))
        }
        Data::DateTime(dt) => {
            let f = dt.as_f64();
            if !f.is_finite() {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "non-finite datetime serial in spreadsheet".to_owned(),
                ));
            }
            let dec = Decimal::try_from(f).map_err(|err| {
                XmlXsdError::XmlMalformedOrEncoding(format!(
                    "failed to convert datetime serial to Decimal: {err}"
                ))
            })?;
            Ok(CellValue::Decimal {
                decimal_str: dec.normalize().to_string(),
                minor_units_i64: None,
            })
        }
        Data::DateTimeIso(s) | Data::DurationIso(s) => Ok(CellValue::Text { value: s.clone() }),
        Data::Error(e) => Ok(CellValue::Text {
            value: format!("#ERR:{e:?}"),
        }),
    }
}
