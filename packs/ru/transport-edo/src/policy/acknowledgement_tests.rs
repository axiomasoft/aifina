//! Exercise the plugin encoder against independent operator wire literals.
use super::*;
use TechAckKind::*;
use aifina_ports::XsdValidationReport;

const SCHEMA: &str = "ON_UNIVSOOB_1_997_00_05_01_01";
struct Report(&'static str, bool);
impl XsdValidator for Report {
    fn validate(&self, _: &[u8], id: &str) -> Result<XsdValidationReport, ProblemDetails> {
        assert_eq!(id, SCHEMA);
        Ok(XsdValidationReport {
            schema_id: self.0.into(),
            valid: self.1,
            engine: "test".into(),
            elapsed_ms: 0,
            violations: vec![],
        })
    }
}

#[test]
fn acknowledgement_bytes_and_preencoded_input() -> Result<(), ProblemDetails> {
    let policy = RuEdoPolicy::load_bundled()?;
    for (kind, literal) in [
        (DeliveryReceipt, "1999"),
        (MandateOrSignatureHold, "2007"),
        (ClarificationRequest, "2999"),
        (Rejection, "3999"),
        (Informational, "4002"),
        (StructuredCustom, "4003"),
        (Rejection, "BLRAPN"),
    ] {
        let custom = literal == "BLRAPN";
        if !custom {
            assert_eq!(policy.wire_code_for(kind)?, literal);
        }
        let mut payload = TechAckPayload {
            wire_code: custom.then(|| literal.into()),
            reason_text: Some("Сумма < 5 & уточнение".into()),
            ..Default::default()
        };
        let body = format!(
            r#"<УниверсальноеСообщение Код="{literal}"><Причина>Сумма &lt; 5 &amp; уточнение</Причина></УниверсальноеСообщение>"#
        );
        let xml = format!(r#"<?xml version="1.0" encoding="windows-1251"?>{body}"#);
        let expected = WINDOWS_1251.encode(&xml).0;
        for (raw, wire) in [
            (None, expected.as_ref()),
            (Some(expected.to_vec()), expected.as_ref()),
            (Some(body.as_bytes().to_vec()), body.as_bytes()),
        ] {
            payload.body_bytes = raw;
            let bytes =
                encode_universal_message_xml(&policy, &Report(SCHEMA, true), kind, &payload)?;
            assert_eq!(bytes, wire);
            for bad in [Report("another", true), Report(SCHEMA, false)] {
                let err = encode_universal_message_xml(&policy, &bad, kind, &payload)
                    .expect_err("schema");
                assert_eq!((err.code.as_str(), err.status), ("axioma.edo.invalid", 422));
            }
        }
    }
    Ok(())
}

#[test]
fn delivery_cannot_substitute_another_acknowledgement() -> Result<(), ProblemDetails> {
    let policy = RuEdoPolicy::load_bundled()?;
    for (wire, body) in [
        (Some("4004"), None),
        (Some("BLRAPN"), None),
        (Some("2999"), None),
        (None, Some("")),
        (None, Some(r#"<Ошибка Код="1999"/>"#)),
        (None, Some("<УниверсальноеСообщение/>")),
        (None, Some(r#"<УниверсальноеСообщение Код="4004"/>"#)),
        (
            None,
            Some(
                r#"<?xml version="1.0" encoding="ISO-8859-1"?><УниверсальноеСообщение Код="1999"/>"#,
            ),
        ),
    ] {
        let payload = TechAckPayload {
            wire_code: wire.map(String::from),
            body_bytes: body.map(|b| b.as_bytes().to_vec()),
            ..Default::default()
        };
        let err =
            encode_universal_message_xml(&policy, &Report(SCHEMA, true), DeliveryReceipt, &payload)
                .expect_err("invalid delivery");
        assert_eq!((err.code.as_str(), err.status), ("axioma.edo.invalid", 422));
    }
    Ok(())
}

#[test]
fn configured_cutoffs_are_inclusive() -> Result<(), Box<dyn std::error::Error>> {
    let operator = OperatorCode::parse("diadoc")?;
    for (before, start) in [("2027-01-10", "2027-01-11"), ("2026-09-30", "2026-10-01")] {
        let policy = RuUsCutoffPolicy::from_json_str(
            &BUNDLED_RU_EDO_POLICY_JSON.replace("2027-01-11", start),
        )?;
        assert_eq!(
            policy.receipt_mode_on(&operator, BusinessDate::parse(before)?),
            ReceiptMode::DualLegacyAndStandard
        );
        assert_eq!(
            policy.receipt_mode_on(&operator, BusinessDate::parse(start)?),
            ReceiptMode::StandardOnly
        );
    }
    Ok(())
}
