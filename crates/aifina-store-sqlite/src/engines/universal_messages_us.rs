//! XML codec for the universal-message body carried by a provider envelope.
//! The caller selects the offline schema from the pack's trusted catalog.
use std::borrow::Cow;

use aifina_core::ProblemDetails;
use aifina_ports::{XsdValidator, edo::UniversalMessageCode};
use aifina_xml_xsd::transcode_cp1251_xml;
use quick_xml::{Reader, events::Event};
use serde::{Deserialize, Serialize};

use crate::engines::upd_503_ukd_502::{encode as encode_cp1251, invalid};

#[derive(Serialize, Deserialize)]
#[serde(remote = "UniversalMessageCode")]
enum XmlCode {
    #[serde(rename = "1999")]
    Us1999Receipt,
    #[serde(rename = "2007")]
    Us2007MchdHold,
    #[serde(rename = "2999")]
    Us2999Clarify,
    #[serde(rename = "3999")]
    Us3999Reject,
    #[serde(rename = "4002")]
    Us4002Info,
    #[serde(rename = "4003")]
    Us4003Structured,
    #[serde(rename = "BLRAPN")]
    BlrapnBelarus,
}

/// Technological response body. The operator envelope identifies the target entity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename = "УниверсальноеСообщение", deny_unknown_fields)]
pub struct UniversalMessage {
    /// Wire code from the RU universal-message catalog.
    #[serde(rename = "@Код", with = "XmlCode")]
    pub code: UniversalMessageCode,
    /// Optional human-readable information for the recipient.
    #[serde(rename = "Причина", default, skip_serializing_if = "Option::is_none")]
    pub reason_text: Option<String>,
}

fn validate(
    validator: &dyn XsdValidator,
    schema_id: &str,
    bytes: &[u8],
) -> Result<(), ProblemDetails> {
    let report = validator.validate(bytes, schema_id)?;
    if report.schema_id != schema_id || !report.valid || !report.violations.is_empty() {
        return Err(invalid(
            "universal message failed requested schema validation",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
enum Root {
    #[serde(rename = "УниверсальноеСообщение")]
    Message(UniversalMessage),
}

impl UniversalMessage {
    /// Encode Windows-1251 XML and validate the actual outbound bytes before release.
    pub fn encode(
        &self,
        validator: &dyn XsdValidator,
        schema_id: &str,
    ) -> Result<Vec<u8>, ProblemDetails> {
        let body = quick_xml::se::to_string(self).map_err(invalid)?;
        let xml = format!(r#"<?xml version="1.0" encoding="windows-1251"?>{body}"#);
        let bytes = encode_cp1251(&xml)?;
        validate(validator, schema_id, &bytes)?;
        Ok(bytes)
    }

    /// Validate the complete input, then decode its declared encoding and XML code.
    pub fn decode(
        xml: &[u8],
        validator: &dyn XsdValidator,
        schema_id: &str,
    ) -> Result<Self, ProblemDetails> {
        validate(validator, schema_id, xml)?;
        let mut reader = Reader::from_reader(xml);
        let utf8 = match reader.read_event().map_err(invalid)? {
            Event::Decl(decl) => match decl.encoding().transpose().map_err(invalid)? {
                Some(e) if e.eq_ignore_ascii_case(b"windows-1251") => {
                    Cow::Owned(transcode_cp1251_xml(xml))
                }
                Some(e) if !e.eq_ignore_ascii_case(b"UTF-8") => {
                    return Err(invalid("unsupported universal-message encoding"));
                }
                _ => Cow::Borrowed(xml),
            },
            _ => Cow::Borrowed(xml),
        };
        // Struct deserialization alone ignores the root name under a permissive schema.
        let Root::Message(message) =
            quick_xml::de::from_str(std::str::from_utf8(&utf8).map_err(invalid)?)
                .map_err(invalid)?;
        Ok(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use UniversalMessageCode::*;
    use aifina_xml_xsd::Libxml2XsdValidator;

    #[test]
    fn edo_port_and_us_codec_roundtrip() {
        let mut validator = Libxml2XsdValidator::new();
        let schema = "us-body";
        validator.register_schema(
            schema,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="УниверсальноеСообщение"><xs:complexType><xs:sequence>
            <xs:element name="Причина" type="xs:string" minOccurs="0"/>
          </xs:sequence><xs:attribute name="Код" type="xs:string" use="required"/>
          </xs:complexType></xs:element></xs:schema>"#
                .as_bytes()
                .to_vec(),
        );
        for (code, literal) in [
            (Us1999Receipt, "1999"),
            (Us2007MchdHold, "2007"),
            (Us2999Clarify, "2999"),
            (Us3999Reject, "3999"),
            (Us4002Info, "4002"),
            (Us4003Structured, "4003"),
            (BlrapnBelarus, "BLRAPN"),
        ] {
            let input = format!(r#"<УниверсальноеСообщение Код="{literal}"/>"#);
            let received = UniversalMessage::decode(input.as_bytes(), &validator, schema)
                .expect("unsigned receipt without reason");
            assert_eq!(received.code, code);
            assert_eq!(received.reason_text, None);
            let bytes = UniversalMessage {
                code,
                reason_text: None,
            }
            .encode(&validator, schema)
            .expect("valid outbound XML");
            assert!(std::str::from_utf8(&bytes).is_err());
            let text = String::from_utf8(transcode_cp1251_xml(&bytes)).expect("UTF-8");
            assert_eq!(text.split_once("?>").expect("declaration").1, input);
        }
        for invalid in [
            r#"<УниверсальноеСообщение Код="4004"/>"#,
            r#"<ДругойКорень Код="1999"/>"#,
        ] {
            let error = UniversalMessage::decode(invalid.as_bytes(), &validator, schema)
                .expect_err("invalid message");
            assert_eq!(
                (error.code.as_str(), error.status),
                ("aifina.validation.invalid_payload", 422)
            );
        }
    }
}
