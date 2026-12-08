use super::*;

/// Pre-screens an ODS `content.xml` stream BEFORE calling `calamine` so huge `number-rows-repeated`
/// or sparse cell counts fail with `status 30` prior to rectangular allocation.
pub(super) fn prescreen_ods_limits(
    workbook_bytes: &[u8],
    max_rows: usize,
    max_cells: usize,
) -> Result<(), XmlXsdError> {
    let mut archive = ZipArchive::new(Cursor::new(workbook_bytes)).map_err(|e| {
        XmlXsdError::ZipBombOrPathTraversal(format!("invalid ODS ZIP container: {e}"))
    })?;
    let Ok(entry) = archive.by_name("content.xml") else {
        return Ok(());
    };
    let mut reader = XmlReader::from_reader(BufReader::new(entry));
    let mut buf = Vec::new();
    let mut total_rows: usize = 0;
    let mut total_cells: usize = 0;
    let mut current_row_repeat: usize = 1;

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e) | Event::Empty(ref e)) => {
                let tag = local_xml_name(e.name().as_ref())?;
                if tag == "table-row" {
                    let mut rep = 1usize;
                    for attr in e.attributes().flatten() {
                        if local_xml_name(attr.key.as_ref())? == "number-rows-repeated"
                            && let Ok(v) = attr.normalized_value(quick_xml::XmlVersion::default())
                            && let Ok(n) = v.trim().parse::<usize>()
                        {
                            rep = n.max(1);
                        }
                    }
                    current_row_repeat = rep;
                    total_rows = total_rows.saturating_add(rep);
                    if total_rows > max_rows {
                        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                            "ODS row ceiling exceeded before materialization (> {max_rows})"
                        )));
                    }
                } else if tag == "table-cell" || tag == "covered-table-cell" {
                    let mut rep = 1usize;
                    for attr in e.attributes().flatten() {
                        if local_xml_name(attr.key.as_ref())? == "number-columns-repeated"
                            && let Ok(v) = attr.normalized_value(quick_xml::XmlVersion::default())
                            && let Ok(n) = v.trim().parse::<usize>()
                        {
                            rep = n.max(1);
                        }
                    }
                    total_cells =
                        total_cells.saturating_add(rep.saturating_mul(current_row_repeat));
                    if total_cells > max_cells {
                        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                            "ODS cell ceiling exceeded before materialization (> {max_cells})"
                        )));
                    }
                }
            }
            Ok(Event::DocType(_)) => {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "DOCTYPE forbidden in ODS content.xml".to_owned(),
                ));
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => {
                return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                    "malformed ODS content.xml: {e}"
                )));
            }
        }
    }
    Ok(())
}
