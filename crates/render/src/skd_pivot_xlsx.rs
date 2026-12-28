//! Pinned report exports. Data is passed to Typst as input, never as source.
use crate::{
    DocKind, PdfaProfile, RenderError, RenderTypstPdfaRequest, StampMode, TypstTemplateBundle,
    XlsxCell,
};
use aifina_core::Money;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

type Column<'a> = (&'a str, Option<aifina_core::CurrencyCode>);

fn columns(rows: &[Value]) -> Result<Vec<Column<'_>>, RenderError> {
    let mut cols = BTreeSet::new();
    for row in rows {
        let fields = row
            .as_object()
            .ok_or_else(|| RenderError::InvalidJcsInput("expected report row".into()))?;
        for (key, value) in fields {
            if key.ends_with("Token") {
                continue;
            }
            let currency = if value.get("minor").is_some() {
                Some(
                    Money::deserialize(value)
                        .map_err(|e| RenderError::InvalidJcsInput(e.to_string()))?
                        .currency,
                )
            } else {
                None
            };
            cols.insert((key.as_str(), currency));
        }
    }
    Ok(cols.into_iter().collect())
}
fn cell(value: &Value, c: Option<aifina_core::CurrencyCode>) -> XlsxCell {
    if let Some(currency) = c {
        return Money::deserialize(value)
            .ok()
            .filter(|m| m.currency == currency)
            .map_or(XlsxCell::Empty, |m| XlsxCell::MoneyMinor { minor: m.minor });
    }
    match value {
        Value::Null => XlsxCell::Empty,
        Value::String(s) => XlsxCell::Text { value: s.clone() },
        other => XlsxCell::Text {
            value: other.to_string(),
        },
    }
}
/// Write a paginated report with a single schema. Reject later fields or currencies
/// that would otherwise be silently dropped from the first page's columns.
pub fn write_report_pages(
    title: &str,
    first: Vec<Value>,
    pages: impl Iterator<Item = Vec<Value>>,
    sink: impl std::io::Write + Send,
) -> Result<(), RenderError> {
    let cols = columns(&first)?;
    let mut drift = false;
    let checked = pages.take_while(|page| {
        drift = !columns(page).is_ok_and(|fields| fields.iter().all(|field| cols.contains(field)));
        !drift
    });
    let cells = |row: &Value| cols.iter().map(|(key, c)| cell(&row[*key], *c)).collect();
    let rows = first
        .iter()
        .map(cells)
        .chain(checked.flatten().map(|row| cells(&row)));
    crate::xlsx_writer::write_xlsx_rows(
        title,
        &headers(&cols),
        rows,
        Some(&std::env::temp_dir()),
        sink,
    )?;
    if drift {
        return Err(RenderError::InvalidJcsInput(
            "report columns changed".into(),
        ));
    }
    Ok(())
}

fn headers(cols: &[Column<'_>]) -> Vec<String> {
    cols.iter()
        .map(|(k, c)| c.map_or_else(|| (*k).to_owned(), |c| format!("{k} ({})", c.as_str())))
        .collect()
}

/// Encode an authorized page to a constant-memory worksheet or archival PDF.
pub fn render_report(
    title: &str,
    watermark: &str,
    rows: &[Value],
    pdf: bool,
) -> Result<Vec<u8>, RenderError> {
    let cols = columns(rows)?;
    let headers = headers(&cols);
    let cells = rows.iter().map(|r| {
        cols.iter()
            .map(|(k, c)| cell(&r[*k], *c))
            .collect::<Vec<_>>()
    });
    if !pdf {
        let mut bytes = Vec::new();
        crate::xlsx_writer::write_xlsx_rows(
            title,
            &headers,
            cells,
            Some(&std::env::temp_dir()),
            &mut bytes,
        )?;
        return Ok(bytes);
    }
    let display = cells
        .map(|r| {
            r.into_iter()
                .map(|v| match v {
                    XlsxCell::Empty => String::new(),
                    XlsxCell::Text { value } => value,
                    XlsxCell::MoneyMinor { minor } => crate::format_minor_kopecks(minor),
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let inputs = aifina_core::canonicalize_jcs_bytes(
        &json!({"title":title,"watermark":watermark,"headers":headers,"rows":display}),
    )
    .map_err(|e| RenderError::InvalidJcsInput(e.to_string()))?;
    let template = r#"#set document(title: sys.inputs.title)
#set text(font: "Liberation Sans")
#set page(numbering: "1")
= #sys.inputs.title
Journal watermark: #sys.inputs.watermark
#for row in sys.inputs.rows {
  for (label, value) in sys.inputs.headers.zip(row) { [#label: #value #linebreak()] }
  parbreak()
}"#;
    crate::compile_pdfa(&RenderTypstPdfaRequest {
        doc_id: title.into(),
        revision: watermark.parse().unwrap_or(0),
        doc_kind: DocKind::Osv,
        stamp_mode: StampMode::None,
        profile: PdfaProfile::Pdfa2uArchival,
        template_bundle: TypstTemplateBundle {
            main_typ: template.into(),
            virtual_files: Default::default(),
            custom_fonts: None,
        },
        inputs_jcs: inputs,
        embedded_xml_win1251: None,
    })
    .map(|r| r.pdf_bytes)
}
#[cfg(test)]
mod tests {
    use super::*;
    use calamine::{Data, Reader, Xlsx};
    #[test]
    fn report_smoke_artifact_formats() -> Result<(), Box<dyn std::error::Error>> {
        let row = json!({"name":"=cmd","amount":{"minor":"999999999999999","currency":"EUR"}});
        let data = [row];
        let xlsx = render_report("Ledger", "4", &data, false)?;
        let mut book = Xlsx::new(std::io::Cursor::new(xlsx))?;
        let sheet = book.worksheet_range("Ledger")?;
        assert_eq!(sheet.get_value((1, 1)), Some(&Data::String("'=cmd".into())));
        assert_eq!(
            sheet
                .get_value((1, 0))
                .ok_or("missing numeric amount")?
                .to_string(),
            "9999999999999.99"
        );
        assert!(
            crate::write_xlsx_constant_memory(
                "Ledger",
                &[],
                &[vec![XlsxCell::MoneyMinor {
                    minor: crate::MAX_SAFE_EXCEL_MINOR + 1
                }]],
                None
            )
            .is_err()
        );
        assert!(render_report("Ledger", "4", &data, true)?.starts_with(b"%PDF-"));
        Ok(())
    }
}

#[test]
fn currency_columns_are_ordered_and_ignore_drilldown_tokens() -> Result<(), RenderError> {
    let rows = [
        json!({"sum":{"minor":"12","currency":"USD"}, "rowToken":"ignored"}),
        json!({"sum":{"minor":"7","currency":"EUR"},"name":"x"}),
        json!({"name":"y"}),
    ];
    let columns = columns(&rows)?;
    let labels: Vec<_> = columns
        .iter()
        .map(|(k, c)| (*k, c.map(|v| v.as_str().to_string())))
        .collect();
    assert_eq!(
        labels,
        [
            ("name", None),
            ("sum", Some("EUR".into())),
            ("sum", Some("USD".into()))
        ]
    );
    let usd = columns[2].1;
    assert!(matches!(
        cell(&rows[0]["sum"], usd),
        XlsxCell::MoneyMinor { minor: 12 }
    ));
    assert!(matches!(cell(&rows[1]["sum"], usd), XlsxCell::Empty));
    assert!(matches!(cell(&rows[2]["sum"], usd), XlsxCell::Empty));
    assert!(matches!(
        cell(&json!({"minor":12,"currency":"USD"}), usd),
        XlsxCell::Empty
    ));
    Ok(())
}
