//! Form/version selection and bounded, incremental VAT book serialization.

use super::{attribute, canonical_input, encode, form_element, rollup_header, statutory_header};
use crate::{
    json::{JVal, as_obj, req_minor_str, req_obj, req_str},
    math::PackErr,
};
use alloc::{format, string::String, vec::Vec};

const BOOKS: [&str; 2] = ["NO_NDS.81", "NO_NDS.91"];
const BOOK_ELEMENTS: [&str; 2] = ["КнигаПокуп", "КнигаПрод"];

/// A declaration stream retains only the header, section cursor and aggregate counts.
/// A failed chunk leaves the cursor unchanged and can be retried.
pub struct ReturnCompiler {
    header: String,
    element: &'static str,
    flags: [Option<u8>; 2],
    cursor: Option<usize>,
    legacy: Option<(String, String)>,
    legacy_rows: usize,
    started: bool,
}

impl ReturnCompiler {
    /// Initializes a stream from the host header. An optional `sectionFlags` map carries
    /// `ПризнСвед` (0 replacement, 1 previously filed unchanged) for each book.
    pub fn new(
        form: &str,
        version: &str,
        period: &str,
        boxes: &[(String, i64)],
        header_jcs: &str,
    ) -> Result<Self, PackErr> {
        let header = canonical_input(header_jcs)?;
        let map = as_obj(&header, "header")?;
        Self::from_input(
            form,
            version,
            period,
            boxes,
            map.get("input").unwrap_or(&header),
        )
    }

    pub(super) fn from_input(
        form: &str,
        version: &str,
        period: &str,
        boxes: &[(String, i64)],
        input: &JVal,
    ) -> Result<Self, PackErr> {
        let knd = form.strip_prefix("KND").unwrap_or(form);
        let element = form_element(knd, version)?;
        let mut flags = [None; 2];
        if let JVal::Object(map) = input
            && let Some(val) = map.get("sectionFlags")
        {
            for (section, value) in as_obj(val, "sectionFlags")? {
                let idx = book_index(section)?;
                flags[idx] = Some(match value {
                    JVal::Int(0) => 0,
                    JVal::Int(1) => 1,
                    _ => return Err(PackErr::invalid("ПризнСвед must be 0 or 1")),
                });
            }
        }
        if flags.contains(&Some(1)) {
            let base = req_str(as_obj(input, "input")?, "baseSnapshotId")?;
            if !base.starts_with("tax_") || base.len() != 30 {
                return Err(PackErr::invalid(
                    "unchanged book requires a base tax snapshot",
                ));
            }
        }
        if knd != "1151001" && flags != [None; 2] {
            return Err(PackErr::invalid("VAT books require KND 1151001"));
        }
        let period = attribute(period)?;
        let header = statutory_header(knd, version, &period, element, boxes)?;
        // The signed KND1151001 rollup has its own schema and keeps exact minor units.
        let legacy = if form == "KND1151001" && flags == [None; 2] {
            Some(rollup_header(form, version, &period, boxes)?)
        } else {
            None
        };
        Ok(Self {
            header,
            element,
            flags,
            cursor: None,
            legacy,
            legacy_rows: 0,
            started: false,
        })
    }

    /// Encoding of bytes emitted by the selected statutory or signed rollup format.
    pub fn encoding(&self) -> &'static str {
        if self.legacy.is_some() {
            "UTF-8"
        } else {
            "windows-1251"
        }
    }

    /// Emits each bounded chunk immediately. Adjacent chunks in a book share a section element.
    pub fn push_chunk(&mut self, section: &str, chunk_jcs: &str) -> Result<Vec<u8>, PackErr> {
        let JVal::Array(rows) = canonical_input(chunk_jcs)? else {
            return Err(PackErr::invalid("expected book rows"));
        };
        self.rows(section, &rows)
    }

    pub(super) fn rows(&mut self, section: &str, rows: &[JVal]) -> Result<Vec<u8>, PackErr> {
        if rows.len() > 2000 {
            return Err(PackErr::invalid("chunk exceeds 2000 rows"));
        }
        let has_book_rows = BOOKS.contains(&section)
            || rows
                .iter()
                .any(|r| matches!(r, JVal::Object(m) if m.contains_key("sectionCode")));
        if self.legacy.is_some() && !has_book_rows {
            if !matches!(section, "main" | "S8" | "S9") {
                return Err(PackErr::invalid("unknown rollup section"));
            }
            self.legacy_rows = self
                .legacy_rows
                .checked_add(rows.len())
                .ok_or_else(|| PackErr::invalid("row count overflow"))?;
            return Ok(Vec::new());
        }
        if self.legacy_rows > 0 {
            return Err(PackErr::invalid("cannot mix aggregate and statutory rows"));
        }
        let chunk_book = if section == "main" {
            None
        } else {
            Some(book_index(section)?)
        };
        if self.element != "НДС" && (!rows.is_empty() || section != "main") {
            return Err(PackErr::invalid("only VAT declarations carry book rows"));
        }
        let mut xml = if self.started {
            String::new()
        } else {
            self.header.clone()
        };
        let mut cursor = self.cursor;
        if let Some(idx) = chunk_book {
            self.advance(&mut xml, &mut cursor, idx)?;
        }
        for row in rows {
            let row = as_obj(row, "invoice")?;
            let idx = match chunk_book {
                Some(idx) => idx,
                None => book_index(req_str(row, "sectionCode")?)?,
            };
            if row.contains_key("sectionCode") && req_str(row, "sectionCode")? != BOOKS[idx] {
                return Err(PackErr::invalid("invoice book disagrees with section"));
            }
            if self.flags[idx] == Some(1) {
                return Err(PackErr::invalid(
                    "unchanged book cannot carry replacement invoices",
                ));
            }
            self.advance(&mut xml, &mut cursor, idx)?;
            let number = attribute(req_str(row, "invoiceNumber")?)?;
            let date = req_str(row, "invoiceDate")?;
            crate::osno::parse_iso_date(date)?;
            let vat = req_obj(row, "vat")?;
            if req_str(vat, "currency")? != "RUB" {
                return Err(PackErr::invalid("invoice VAT currency must be RUB"));
            }
            let minor = req_minor_str(vat, "minor")?;
            xml.push_str(&format!(
                r#"<СчетФактура Номер="{number}" Дата="{date}" НДСКоп="{minor}"/>"#
            ));
        }
        let bytes = encode(&xml)?;
        self.cursor = cursor;
        self.started = true;
        self.legacy = None;
        Ok(bytes)
    }

    fn advance(
        &self,
        xml: &mut String,
        cursor: &mut Option<usize>,
        next: usize,
    ) -> Result<(), PackErr> {
        if *cursor == Some(next) {
            return Ok(());
        }
        if cursor.is_some_and(|last| last > next) {
            return Err(PackErr::invalid("VAT books must be in section order"));
        }
        let first = cursor.map_or(0, |last| last + 1);
        if let Some(last) = *cursor {
            xml.push_str(&format!("</{}>", BOOK_ELEMENTS[last]));
        }
        for (idx, element) in BOOK_ELEMENTS.iter().enumerate().take(next).skip(first) {
            if self.flags[idx].is_some() {
                xml.push_str(&self.open_book(idx));
                xml.push_str(&format!("</{element}>"));
            }
        }
        xml.push_str(&self.open_book(next));
        *cursor = Some(next);
        Ok(())
    }

    fn open_book(&self, idx: usize) -> String {
        format!(
            r#"<{} КодРазд="{}" ПризнСвед="{}">"#,
            BOOK_ELEMENTS[idx],
            BOOKS[idx],
            self.flags[idx].unwrap_or(0)
        )
    }

    /// Emits unvisited declared books and the document trailer, consuming the stream.
    pub fn finish(self) -> Result<Vec<u8>, PackErr> {
        if let Some((header, body)) = self.legacy {
            return Ok(format!("{header}{}\">{body}</VatReturn>", self.legacy_rows).into_bytes());
        }
        let mut xml = if self.started {
            String::new()
        } else {
            self.header.clone()
        };
        let mut cursor = self.cursor;
        for idx in cursor.map_or(0, |c| c + 1)..BOOKS.len() {
            if self.flags[idx].is_some() {
                self.advance(&mut xml, &mut cursor, idx)?;
            }
        }
        if let Some(last) = cursor {
            xml.push_str(&format!("</{}>", BOOK_ELEMENTS[last]));
        }
        xml.push_str(&format!("</{}></Документ></Файл>", self.element));
        encode(&xml)
    }
}

fn book_index(section: &str) -> Result<usize, PackErr> {
    BOOKS
        .iter()
        .position(|&s| s == section)
        .ok_or_else(|| PackErr::invalid("unknown VAT book section"))
}
