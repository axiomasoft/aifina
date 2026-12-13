//! Textual reference preservation and the version boundary on provider files.
#![forbid(unsafe_code)]
use aifina_ports::{SandboxQuota, tabular::AcquiringFormat};
use aifina_xml_xsd::acquiring_registry_parser::parse;

#[test]
fn legacy_reference_is_opaque_and_contradictory_extensions_fail()
-> Result<(), Box<dyn std::error::Error>> {
    let header = "settlement_date,slip_id,network_id,gross_minor,fee_minor,currency,is_sbp";
    let row = "2026-04-13,S1,0007,400,4,RUB,true";
    let read = |s: &str| {
        parse(
            AcquiringFormat::Csv,
            s.as_bytes(),
            &SandboxQuota::default_spreadsheet(),
        )
    };
    let file = read(&format!("{header}\n{row}"))?;
    assert_eq!(file.network_ids["S1"], "0007");
    assert!(file.evidence_v2.is_empty());
    let detail = r#""{""channel"":""SBP_NSPK_EXEMPT"",""namespace"":""QRC"",""operation"":""SALE"",""operationDate"":""2026-04-10"",""timestampMs"":1}""#;
    let valid = row.replace("0007", "00000000000000000000000000000007");
    assert_eq!(
        read(&format!("{header},evidence_v2\n{valid},{detail}"))?
            .evidence_v2
            .len(),
        1
    );
    for input in [
        format!("{header},evidence_v2\n{row},{detail}"),
        format!(
            "{header},evidence_v2\n{},{detail}",
            valid.replace("true", "false")
        ),
        format!("{header}\n{row}\n{row}"),
        format!("{header},evidence_v3\n{valid},{detail}"),
    ] {
        let err = read(&input).err().ok_or("invalid register accepted")?;
        assert_eq!(err.status, 422);
        assert_eq!(err.code, "aifina.bank.invalid_acquiring_registry");
    }
    Ok(())
}
