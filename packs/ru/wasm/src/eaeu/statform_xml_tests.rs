use super::statform_xml::{StatFormLineInput, generate_statform_packages};
use super::{Direction, EaeuCompliancePolicy};
use aifina_ports::XsdValidator;
use aifina_xml_xsd::Libxml2XsdValidator;

#[test]
fn statform_xml_validates_against_atcp_xsd() {
    let policy_jcs = r#"{"eaeu_countries":{"BY":{"iso2":"BY","kvo_b2c_art147":"48","oksm":"112"}},"eaeu_policy":{"forms":{"b2c_art147_kvos":"48 49 50 51","import_knd":"1151088","statform_format_version":"1.0","statform_schema_id":"FTS_STATFORM_PP891"},"windows":{"rounding_mode":"HALF_UP","statform_max_lines":999}}}"#;
    let policy = EaeuCompliancePolicy::from_jcs(policy_jcs).expect("parse EAEU policy");
    let items = [StatFormLineInput {
        country_code: "BY".into(),
        currency: "RUB".into(),
        tnved_10: "6109100000".into(),
        gross_weight_mg: 1_250_000,
        invoice_minor: 1_000_000,
        qty_micro: 2_000_000,
        fx_num: 1,
        fx_den: 90,
    }];
    let pkgs = generate_statform_packages(
        &policy,
        ("7707083893", "ООО Экспортер"),
        ("2026-12", Direction::Export, None),
        &items,
    )
    .expect("generate statform");
    assert_eq!(pkgs.len(), 1);
    let mut validator = Libxml2XsdValidator::new();
    validator.register_schema(
        "FTS_STATFORM_PP891",
        include_bytes!("../../../atcp/schemas/fts_statform_pp891.xsd").to_vec(),
    );
    let report = validator
        .validate(&pkgs[0].xml_bytes, "FTS_STATFORM_PP891")
        .expect("XSD validate");
    assert!(
        report.valid,
        "StatForm XSD violations: {:?}",
        report.violations
    );
}
