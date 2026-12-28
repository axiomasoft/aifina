use std::fs;
use std::path::Path;

use super::run;

fn write_minimal_pack(root: &Path, expected_minor: &str) -> Result<(), Box<dyn std::error::Error>> {
    let atcp = root.join("packs/xx/atcp");
    for d in [
        "rules",
        "catalogs",
        "golden_tests",
        "schemas",
        "templates/typst",
    ] {
        fs::create_dir_all(atcp.join(d))?;
    }
    fs::write(
        atcp.join("manifest.json"),
        r#"{"packId":"xx-test","version":"1.0.0","minSdkVersion":"0.1.0","jurisdiction":"XX","channel":"development","packKind":"federal_base","extensionSlots":[]}"#,
    )?;
    fs::write(
        atcp.join("rules/rules.json"),
        r#"[{"rule_code":"VAT_20","valid_from":"2026-01-01","valid_to":"2027-01-01","rate_num":20,"rate_den":120,"rounding_mode":"HALF_UP","condition_cel":"doc_type == 'sale'","repartition":{"vat":1},"entry_kind":"TAX_OUTPUT","gl_role":"vat_out","legal_source_ref":"art1"}]"#,
    )?;
    fs::write(atcp.join("coa_profile.json"), r#"{"vat_out":"68.02"}"#)?;
    fs::write(atcp.join("onboarding_presets.json"), "[]")?;
    fs::write(atcp.join("report_mappings.json"), "{}")?;
    fs::write(
        atcp.join("catalogs/coverage_registry.json"),
        r#"{"XX":"VerifiedRateActive"}"#,
    )?;
    fs::write(
        atcp.join("golden_tests/vat.json"),
        format!(
            r#"[{{"basis":{{"amount":{{"minor":"12000","currency":"RUB"}},"reporting_amount":{{"minor":"12000","currency":"RUB"}},"exponent":2,"reporting_exponent":2}},"date":"2026-06-01","doc_type":"sale","expected":{{"minor":"{expected_minor}","currency":"RUB"}}}}]"#
        ),
    )?;
    fs::write(
        atcp.join("schemas/min.xsd"),
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="root" type="xs:string"/></xs:schema>"#,
    )?;
    fs::write(atcp.join("templates/typst/act.typ"), "= Test Fixture\n")?;
    Ok(())
}

#[test]
fn three_level_gate_passes_and_emits_64_chunk_cas() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    write_minimal_pack(tmp.path(), "2000")?;
    let out = tmp.path().join("out");
    let root_str = tmp.path().to_str().ok_or("utf8")?;
    let out_str = out.to_str().ok_or("utf8")?;
    let res = run(&[
        "--pack",
        "xx",
        "--root",
        root_str,
        "--out",
        out_str,
        "--verify-golden",
        "--check-wit-semver",
    ])?;
    assert_eq!(res["level2"]["goldenVerified"], true);
    assert_eq!(res["level3"]["cas"]["schemaVersion"], "atcp/2.0");
    assert_eq!(res["level3"]["cas"]["chunkCount"], 64);
    assert!(out.join("cas_manifest.jcs.json").is_file());
    Ok(())
}

#[test]
fn level2_rejects_one_minor_unit_mismatch() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    write_minimal_pack(tmp.path(), "2001")?;
    let root_str = tmp.path().to_str().ok_or("utf8")?;
    let err = run(&["--pack", "xx", "--root", root_str, "--verify-golden"])
        .expect_err("1 minor-unit mismatch must fail L2");
    assert_eq!(err.status, 422);
    Ok(())
}
