use super::*;

pub(super) fn selected_sheets(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    options: &CalamineParseOptions,
) -> Result<Vec<(String, String)>, XmlXsdError> {
    // 1. Parse `xl/_rels/workbook.xml.rels` -> rId -> sheet entry path.
    let mut rel_targets: BTreeMap<String, String> = BTreeMap::new();
    if let Some(rels_xml) = read_zip_entry_text(archive, "xl/_rels/workbook.xml.rels")? {
        let mut reader = XmlReader::from_str(&rels_xml);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(ref e) | Event::Empty(ref e)) => {
                    if local_xml_name(e.name().as_ref())? == "Relationship" {
                        let mut id = None;
                        let mut target = None;
                        for attr in e.attributes().flatten() {
                            let k = local_xml_name(attr.key.as_ref())?;
                            let v = attr
                                .normalized_value(quick_xml::XmlVersion::default())
                                .map_err(|err| {
                                    XmlXsdError::XmlMalformedOrEncoding(format!(
                                        "malformed rels attribute: {err}"
                                    ))
                                })?;
                            if k == "Id" {
                                id = Some(v.into_owned());
                            } else if k == "Target" {
                                target = Some(v.into_owned());
                            }
                        }
                        if let (Some(id_v), Some(t_v)) = (id, target) {
                            rel_targets.insert(id_v, normalize_ooxml_target(&t_v));
                        }
                    }
                }
                Ok(Event::DocType(_)) => {
                    return Err(XmlXsdError::XmlMalformedOrEncoding(
                        "DOCTYPE forbidden in XLSX workbook.xml.rels".to_owned(),
                    ));
                }
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(e) => {
                    return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                        "malformed XLSX rels XML: {e}"
                    )));
                }
            }
        }
    }

    // 2. Parse `xl/workbook.xml` -> list of `(sheet_name, target_zip_path)`.
    let wb_xml = read_zip_entry_text(archive, "xl/workbook.xml")?.ok_or_else(|| {
        XmlXsdError::XmlMalformedOrEncoding("XLSX missing xl/workbook.xml".to_owned())
    })?;
    let mut sheet_entries: Vec<(String, String)> = Vec::new();
    {
        let mut reader = XmlReader::from_str(&wb_xml);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(ref e) | Event::Empty(ref e)) => {
                    if local_xml_name(e.name().as_ref())? == "sheet" {
                        let mut name = None;
                        let mut rid = None;
                        for attr in e.attributes().flatten() {
                            let k = local_xml_name(attr.key.as_ref())?;
                            let v = attr
                                .normalized_value(quick_xml::XmlVersion::default())
                                .map_err(|err| {
                                    XmlXsdError::XmlMalformedOrEncoding(format!(
                                        "malformed workbook sheet attr: {err}"
                                    ))
                                })?;
                            if k == "name" {
                                name = Some(v.into_owned());
                            } else if k == "id" {
                                rid = Some(v.into_owned());
                            }
                        }
                        if let Some(sheet_name) = name {
                            let idx = sheet_entries.len() + 1;
                            let path = rid
                                .and_then(|r| rel_targets.get(&r).cloned())
                                .unwrap_or_else(|| format!("xl/worksheets/sheet{idx}.xml"));
                            sheet_entries.push((sheet_name, path));
                        }
                    }
                }
                Ok(Event::DocType(_)) => {
                    return Err(XmlXsdError::XmlMalformedOrEncoding(
                        "DOCTYPE forbidden in XLSX workbook.xml".to_owned(),
                    ));
                }
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(e) => {
                    return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                        "malformed XLSX workbook.xml: {e}"
                    )));
                }
            }
        }
    }

    let selected_sheets: Vec<(String, String)> = match &options.sheet_name {
        Some(target_name) => {
            let found = sheet_entries
                .into_iter()
                .find(|(name, _)| name == target_name)
                .ok_or_else(|| {
                    XmlXsdError::XmlMalformedOrEncoding(format!(
                        "worksheet '{target_name}' not found in XLSX workbook"
                    ))
                })?;
            vec![found]
        }
        None => sheet_entries,
    };
    Ok(selected_sheets)
}

pub(super) fn shared_strings(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    max_cells: usize,
) -> Result<Vec<String>, XmlXsdError> {
    // 3. Stream `xl/sharedStrings.xml` if present (bounded by `max_cells`).
    let mut shared_strings: Vec<String> = Vec::new();
    if let Ok(ss_entry) = archive.by_name("xl/sharedStrings.xml") {
        let mut reader = XmlReader::from_reader(BufReader::new(ss_entry));
        let mut buf = Vec::new();
        let mut in_si = false;
        let mut in_t = false;
        let mut cur_str = String::new();
        loop {
            buf.clear();
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(ref e)) => {
                    let tag = local_xml_name(e.name().as_ref())?;
                    if tag == "si" {
                        in_si = true;
                        cur_str.clear();
                    } else if in_si && tag == "t" {
                        in_t = true;
                    }
                }
                Ok(Event::Text(ref t)) if in_si && in_t => {
                    let raw_s = t.xml10_content().map_err(|e| {
                        XmlXsdError::XmlMalformedOrEncoding(format!(
                            "malformed sharedStrings text: {e}"
                        ))
                    })?;
                    let s = quick_xml::escape::unescape(&raw_s).map_err(|e| {
                        XmlXsdError::XmlMalformedOrEncoding(format!(
                            "malformed sharedStrings entity: {e}"
                        ))
                    })?;
                    cur_str.push_str(&s);
                }
                Ok(Event::End(ref e)) => {
                    let tag = local_xml_name(e.name().as_ref())?;
                    if tag == "t" {
                        in_t = false;
                    } else if tag == "si" {
                        in_si = false;
                        if shared_strings.len() >= max_cells.max(1) {
                            return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                                "XLSX sharedStrings table exceeded cell ceiling ({max_cells})"
                            )));
                        }
                        shared_strings.push(std::mem::take(&mut cur_str));
                    }
                }
                Ok(Event::DocType(_)) => {
                    return Err(XmlXsdError::XmlMalformedOrEncoding(
                        "DOCTYPE forbidden in XLSX sharedStrings.xml".to_owned(),
                    ));
                }
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(e) => {
                    return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                        "malformed XLSX sharedStrings.xml: {e}"
                    )));
                }
            }
        }
    }
    Ok(shared_strings)
}
