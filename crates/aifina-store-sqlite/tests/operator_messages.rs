//! Operator message wire contracts and mailbox dispatch.
#![forbid(unsafe_code)]
use aifina_pack_ru_wasm::edo::universal_messages_us as guest;
use aifina_ports::{
    XsdValidator,
    edo::UniversalMessageCode::{self, *},
};
use aifina_store_sqlite::engines::universal_messages_us::UniversalMessage;
use aifina_xml_xsd::Libxml2XsdValidator;
use encoding_rs::WINDOWS_1251;
use guest::UniversalMessageCode as GuestCode;

#[path = "operator_messages/dispatch.rs"]
mod dispatch;

const SCHEMA: &str = "ON_UNIVSOOB_1_997_00_05_01_01";
const EXPECT: [(UniversalMessageCode, GuestCode, &str); 7] = [
    (Us1999Receipt, GuestCode::Us1999Receipt, "1999"),
    (Us2007MchdHold, GuestCode::Us2007MchdHold, "2007"),
    (Us2999Clarify, GuestCode::Us2999Clarify, "2999"),
    (Us3999Reject, GuestCode::Us3999Reject, "3999"),
    (Us4002Info, GuestCode::Us4002Info, "4002"),
    (Us4003Structured, GuestCode::Us4003Structured, "4003"),
    (BlrapnBelarus, GuestCode::BlrapnBelarus, "BLRAPN"),
];

fn validator() -> Libxml2XsdValidator {
    let mut validator = Libxml2XsdValidator::new();
    validator.register_schema(
        SCHEMA,
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    <xs:element name="УниверсальноеСообщение"><xs:complexType><xs:sequence>
      <xs:element name="Причина" type="xs:string" minOccurs="0"/>
    </xs:sequence><xs:attribute name="Код" type="xs:string" use="required"/>
    </xs:complexType></xs:element></xs:schema>"#
            .as_bytes()
            .to_vec(),
    );
    validator
}

fn outbound(literal: &str) -> Vec<u8> {
    let xml = format!(
        r#"<?xml version="1.0" encoding="windows-1251"?><УниверсальноеСообщение Код="{literal}"><Причина>Сумма &lt; 5 &amp; уточнение</Причина></УниверсальноеСообщение>"#
    );
    WINDOWS_1251.encode(&xml).0.into_owned()
}

#[test]
fn operator_wire_and_guest_agree_with_literal_messages() -> Result<(), Box<dyn std::error::Error>> {
    let validator = validator();
    for (code, guest_code, literal) in EXPECT {
        let expected = outbound(literal);
        let reason_text = Some("Сумма < 5 & уточнение".to_owned());
        assert_eq!(
            UniversalMessage { code, reason_text }.encode(&validator, SCHEMA)?,
            expected
        );
        assert_eq!(GuestCode::from_wire(literal).expect("catalog"), guest_code);
        assert_eq!(guest_code.as_wire(), literal);
        assert_eq!(
            guest::UniversalMessage {
                code: guest_code,
                reason_text: Some("Сумма < 5 & уточнение".into())
            }
            .encode_cp1251()
            .expect("guest XML"),
            expected
        );
        let input = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><УниверсальноеСообщение Код="{literal}"><Причина>Сумма &lt; 5 &amp; уточнение</Причина></УниверсальноеСообщение>"#
        );
        for bytes in [input.as_bytes(), &expected] {
            let actual = UniversalMessage::decode(bytes, &validator, SCHEMA)?;
            assert_eq!(actual.code, code);
            assert_eq!(actual.reason_text.as_deref(), Some("Сумма < 5 & уточнение"));
            let parsed = guest::UniversalMessage::decode_xml(bytes).expect("guest decode");
            assert_eq!(parsed.code, guest_code);
            assert_eq!(parsed.reason_text.as_deref(), Some("Сумма < 5 & уточнение"));
        }
    }
    Ok(())
}

#[test]
fn reject_invalid_operator_documents() {
    let mut validator = validator();
    validator.register_schema("other",r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="ДругойКорень" type="xs:anyType"/></xs:schema>"#.as_bytes().to_vec());
    for (schema, input) in [
        (SCHEMA, r#"<УниверсальноеСообщение Код="4004"/>"#),
        (SCHEMA, r#"<ДругойКорень Код="1999"/>"#),
        ("other", r#"<ДругойКорень Код="1999"/>"#),
        ("other", r#"<УниверсальноеСообщение Код="1999"/>"#),
        (SCHEMA, "<УниверсальноеСообщение/>"),
        (
            SCHEMA,
            r#"<?xml version="1.0" encoding="ISO-8859-1"?><УниверсальноеСообщение Код="1999"/>"#,
        ),
    ] {
        let err = UniversalMessage::decode(input.as_bytes(), &validator, schema)
            .expect_err("invalid message");
        assert_eq!(
            (err.code.as_str(), err.status),
            ("aifina.validation.invalid_payload", 422),
            "{input}"
        );
    }
    // UTF-8 bytes mislabeled as Windows-1251 fail during XML parsing before serde.
    let mislabeled =
        r#"<?xml version="1.0" encoding="windows-1251"?><УниверсальноеСообщение Код="1999"/>"#;
    let err = UniversalMessage::decode(mislabeled.as_bytes(), &validator, SCHEMA)
        .expect_err("wrong byte encoding");
    assert_eq!(
        (err.code.as_str(), err.status),
        ("aifina.parser.xsd_invalid", 422)
    );
    let guest_error = guest::UniversalMessage::decode_xml(&outbound("4004"))
        .expect_err("guest must reject unknown wire codes");
    assert_eq!(guest_error.code, "aifina.tax.invalid_input");
    let missing = UniversalMessage::decode(&outbound("1999"), &validator, "absent")
        .expect_err("missing schema");
    assert_eq!(missing.code, "aifina.resource.not_found");
    for (schema, reason) in [("other", "Ошибка"), (SCHEMA, "🧾")] {
        let err = UniversalMessage {
            code: Us1999Receipt,
            reason_text: Some(reason.into()),
        }
        .encode(&validator, schema)
        .expect_err("bad outbound");
        assert_eq!(
            (err.code.as_str(), err.status),
            ("aifina.validation.invalid_payload", 422)
        );
    }
}

#[test]
fn validator_must_attest_to_requested_schema() {
    struct WrongSchema;
    impl XsdValidator for WrongSchema {
        fn validate(
            &self,
            xml: &[u8],
            _: &str,
        ) -> Result<aifina_ports::XsdValidationReport, aifina_core::ProblemDetails> {
            validator().validate(xml, SCHEMA)
        }
    }
    let err = UniversalMessage::decode(&outbound("1999"), &WrongSchema, "requested")
        .expect_err("wrong report");
    assert_eq!(
        (err.code.as_str(), err.status),
        ("aifina.validation.invalid_payload", 422)
    );
}
