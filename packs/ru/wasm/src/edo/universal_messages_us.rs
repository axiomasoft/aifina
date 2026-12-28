//! XML codec for universal messages (`УниверсальноеСообщение`, CP1251/UTF-8).

#![forbid(unsafe_code)]

use super::{encode_cp1251, has_invalid_xml_chars, push_close, push_elem};
use crate::escape_xml;
use crate::math::PackErr;
use alloc::{borrow::Cow, format, string::String, vec::Vec};

/// Wire code from the RU universal-message catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UniversalMessageCode {
    /// `1999` — receipt acknowledgement.
    Us1999Receipt,
    /// `2007` — MChD hold.
    Us2007MchdHold,
    /// `2999` — clarification request.
    Us2999Clarify,
    /// `3999` — rejection.
    Us3999Reject,
    /// `4002` — informational notice.
    Us4002Info,
    /// `4003` — structured message.
    Us4003Structured,
    /// `BLRAPN` — Belarus cross-border APNs.
    BlrapnBelarus,
}

impl UniversalMessageCode {
    /// Wire attribute value for `@Код`.
    #[must_use]
    pub const fn as_wire(self) -> &'static str {
        match self {
            Self::Us1999Receipt => "1999",
            Self::Us2007MchdHold => "2007",
            Self::Us2999Clarify => "2999",
            Self::Us3999Reject => "3999",
            Self::Us4002Info => "4002",
            Self::Us4003Structured => "4003",
            Self::BlrapnBelarus => "BLRAPN",
        }
    }

    /// Parse wire `@Код` string.
    pub fn from_wire(raw: &str) -> Result<Self, PackErr> {
        match raw {
            "1999" => Ok(Self::Us1999Receipt),
            "2007" => Ok(Self::Us2007MchdHold),
            "2999" => Ok(Self::Us2999Clarify),
            "3999" => Ok(Self::Us3999Reject),
            "4002" => Ok(Self::Us4002Info),
            "4003" => Ok(Self::Us4003Structured),
            "BLRAPN" => Ok(Self::BlrapnBelarus),
            _ => Err(PackErr::invalid("unknown universal-message code")),
        }
    }
}

/// Technological response body carried by an EDO operator envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UniversalMessage {
    /// Wire code from the RU universal-message catalog.
    pub code: UniversalMessageCode,
    /// Optional human-readable information for the recipient.
    pub reason_text: Option<String>,
}

impl UniversalMessage {
    /// Encode Windows-1251 XML bytes (`<?xml version="1.0" encoding="windows-1251"?>...`).
    pub fn encode_cp1251(&self) -> Result<Vec<u8>, PackErr> {
        let mut xml = String::from(r#"<?xml version="1.0" encoding="windows-1251"?>"#);
        match &self.reason_text {
            Some(reason) => {
                if has_invalid_xml_chars(reason) {
                    return Err(PackErr::invalid("invalid XML characters in reason_text"));
                }
                push_elem(
                    &mut xml,
                    "УниверсальноеСообщение",
                    &[("Код", self.code.as_wire())],
                    false,
                );
                xml.push_str("<Причина>");
                xml.push_str(&escape_xml(reason));
                xml.push_str("</Причина>");
                push_close(&mut xml, "УниверсальноеСообщение");
            }
            None => {
                push_elem(
                    &mut xml,
                    "УниверсальноеСообщение",
                    &[("Код", self.code.as_wire())],
                    true,
                );
            }
        }
        encode_cp1251(&xml)
    }

    /// Decode a universal-message XML payload (Windows-1251 or UTF-8).
    pub fn decode_xml(xml: &[u8]) -> Result<Self, PackErr> {
        let text = decode_xml_text(xml)?;
        let body = strip_xml_decl(&text).trim();
        let rest = body
            .strip_prefix("<УниверсальноеСообщение")
            .ok_or_else(|| PackErr::invalid("expected <УниверсальноеСообщение> root"))?;
        let gt = rest
            .find('>')
            .ok_or_else(|| PackErr::invalid("malformed root tag"))?;
        let attrs = &rest[..gt];
        let code = extract_attr(attrs, "Код")?;
        let parsed_code = UniversalMessageCode::from_wire(&code)?;
        let after = &rest[gt + 1..];
        if attrs.ends_with('/') {
            if !after.trim().is_empty() {
                return Err(PackErr::invalid("trailing XML after empty root"));
            }
            return Ok(Self {
                code: parsed_code,
                reason_text: None,
            });
        }
        let inner = after
            .strip_suffix("</УниверсальноеСообщение>")
            .ok_or_else(|| PackErr::invalid("missing closing </УниверсальноеСообщение>"))?
            .trim();
        let reason_text = if inner.is_empty() {
            None
        } else if let Some(r) = inner
            .strip_prefix("<Причина>")
            .and_then(|s| s.strip_suffix("</Причина>"))
        {
            Some(unescape_xml(r)?)
        } else {
            return Err(PackErr::invalid(
                "unexpected child element in УниверсальноеСообщение",
            ));
        };
        Ok(Self {
            code: parsed_code,
            reason_text,
        })
    }
}

fn decode_xml_text(xml: &[u8]) -> Result<Cow<'_, str>, PackErr> {
    if let Ok(s) = core::str::from_utf8(xml) {
        if let Some(enc) = decl_encoding(s)
            && !enc.eq_ignore_ascii_case("utf-8")
            && !enc.eq_ignore_ascii_case("windows-1251")
        {
            return Err(PackErr::invalid("unsupported universal-message encoding"));
        }
        if decl_encoding(s).is_some_and(|e| e.eq_ignore_ascii_case("windows-1251")) {
            let (decoded, _, err) = encoding_rs::WINDOWS_1251.decode(xml);
            if err {
                return Err(PackErr::invalid("invalid Windows-1251 XML bytes"));
            }
            return Ok(Cow::Owned(decoded.into_owned()));
        }
        return Ok(Cow::Borrowed(s));
    }
    let (decoded, _, err) = encoding_rs::WINDOWS_1251.decode(xml);
    if err {
        return Err(PackErr::invalid("invalid Windows-1251 XML bytes"));
    }
    Ok(Cow::Owned(decoded.into_owned()))
}

fn decl_encoding(s: &str) -> Option<&str> {
    let decl = s.trim_start().strip_prefix("<?xml")?.split("?>").next()?;
    let idx = decl.find("encoding=")?;
    let after = &decl[idx + "encoding=".len()..];
    let q = after.as_bytes().first().copied()?;
    if q != b'"' && q != b'\'' {
        return None;
    }
    after[1..].split(q as char).next()
}

fn strip_xml_decl(s: &str) -> &str {
    let trimmed = s.trim_start();
    if let Some(rest) = trimmed.strip_prefix("<?xml")
        && let Some(end) = rest.find("?>")
    {
        return &rest[end + 2..];
    }
    trimmed
}

fn extract_attr(attrs: &str, name: &str) -> Result<String, PackErr> {
    let needle = format!("{name}=\"");
    let start = attrs
        .find(&needle)
        .ok_or_else(|| PackErr::invalid("missing required attribute"))?;
    let val_start = start + needle.len();
    let end = attrs[val_start..]
        .find('"')
        .ok_or_else(|| PackErr::invalid("unterminated attribute"))?;
    unescape_xml(&attrs[val_start..val_start + end])
}

fn unescape_xml(raw: &str) -> Result<String, PackErr> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let semi = after
            .find(';')
            .ok_or_else(|| PackErr::invalid("unterminated XML entity"))?;
        match &after[..semi] {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ => return Err(PackErr::invalid("unsupported XML entity")),
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use UniversalMessageCode::*;
    use aifina_ports::XsdValidator;
    use aifina_xml_xsd::{Libxml2XsdValidator, transcode_cp1251_xml};

    #[test]
    fn universal_message_roundtrip_and_xsd_validation() {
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
            let msg = UniversalMessage {
                code,
                reason_text: Some("Сумма < 5 & уточнение".to_string()),
            };
            let bytes = msg.encode_cp1251().expect("CP1251 encode");
            let report = validator.validate(&bytes, schema).expect("XSD validate");
            assert!(report.valid, "XSD violations: {:?}", report.violations);
            let utf8 = String::from_utf8(transcode_cp1251_xml(&bytes)).expect("UTF-8 XML");
            assert!(utf8.contains(&format!("Код=\"{literal}\"")));
            assert_eq!(
                UniversalMessage::decode_xml(&bytes).expect("CP1251 decode"),
                msg
            );
            assert_eq!(
                UniversalMessage::decode_xml(utf8.as_bytes()).expect("UTF-8 decode"),
                msg
            );
        }
        assert!(
            UniversalMessage::decode_xml(r#"<УниверсальноеСообщение Код="4004"/>"#.as_bytes())
                .is_err()
        );
        assert!(UniversalMessage::decode_xml(r#"<ДругойКорень Код="1999"/>"#.as_bytes()).is_err());
    }
}
