//! Pure formal XML emitter for document inventory `ON_DOCNPNO` v5.03 (KND 1184002).

#![forbid(unsafe_code)]

use super::{basename_for_prefix, encode_cp1251, format_dd_mm_yyyy};
use crate::math::PackErr;
use alloc::{format, string::String, vec::Vec};

/// Pack validator registry key for the document inventory.
pub const SCHEMA_ID: &str = "ON_DOCNPNO_5_03";

/// Inventory fields supplied by the statutory form renderer.
pub struct Inventory<'a> {
    /// Complete `ON_DOCNPNO` file identity without `.xml` extension.
    pub file_id: &'a str,
    /// ISO `YYYY-MM-DD` date on the inventory.
    pub date_iso: &'a str,
    /// Statutory child elements of `Документ` from the pack form.
    pub document_elements: &'a str,
}

impl Inventory<'_> {
    /// Encode Windows-1251 `ON_DOCNPNO` v5.03 XML bytes and return `(filename, bytes)`.
    pub fn encode_cp1251(&self) -> Result<(String, Vec<u8>), PackErr> {
        let filename = basename_for_prefix(self.file_id, "ON_DOCNPNO")?;
        let date_ru = format_dd_mm_yyyy(self.date_iso)?;
        let xml = format!(
            r#"<?xml version="1.0" encoding="windows-1251"?><Файл ИдФайл="{}" ВерсПрог="AiFina" ВерсФорм="5.03"><Документ КНД="1184002" ДатаДок="{}">{}</Документ></Файл>"#,
            self.file_id, date_ru, self.document_elements
        );
        let bytes = encode_cp1251(&xml)?;
        Ok((filename, bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_ports::XsdValidator;
    use aifina_xml_xsd::Libxml2XsdValidator;

    #[test]
    fn inventory_xml_emits_cp1251_and_validates_against_xsd() {
        let mut validator = Libxml2XsdValidator::new();
        validator.register_schema(
            SCHEMA_ID,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="Файл"><xs:complexType><xs:sequence>
                <xs:element name="Документ"><xs:complexType><xs:sequence>
                  <xs:element name="Опись" type="xs:string"/>
                </xs:sequence>
                <xs:attribute name="КНД" type="xs:string" use="required"/>
                <xs:attribute name="ДатаДок" type="xs:string" use="required"/>
                </xs:complexType></xs:element>
              </xs:sequence>
              <xs:attribute name="ИдФайл" type="xs:string" use="required"/>
              <xs:attribute name="ВерсПрог" type="xs:string" use="required"/>
              <xs:attribute name="ВерсФорм" type="xs:string" use="required"/>
              </xs:complexType></xs:element>
            </xs:schema>"#
                .as_bytes()
                .to_vec(),
        );
        let inv = Inventory {
            file_id: "ON_DOCNPNO_7707083893_20261208_001",
            date_iso: "2026-12-08",
            document_elements: "<Опись>Счет-фактура №1</Опись>",
        };
        let (filename, bytes) = inv.encode_cp1251().expect("encode inventory");
        assert_eq!(filename, "ON_DOCNPNO_7707083893_20261208_001.xml");
        let report = validator.validate(&bytes, SCHEMA_ID).expect("XSD validate");
        assert!(report.valid, "violations: {:?}", report.violations);
    }
}
