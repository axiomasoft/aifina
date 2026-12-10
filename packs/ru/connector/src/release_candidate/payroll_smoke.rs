use super::*;

#[test]
fn component_catalog_in_inventory() -> Result<(), Box<dyn std::error::Error>> {
    let archive = prepare_release("2026.10.0", vec![])?;
    let path = "catalogs/catalog_attributes.json";
    let manifest: Value = serde_json::from_slice(&archive.manifest)?;
    let files = manifest["files"].as_array().ok_or("inventory")?;
    let item = files.iter().find(|f| f["path"] == path).ok_or("catalog")?;
    let digest = hex::encode(Sha256::digest(&archive.files[path]));
    assert_eq!(item["sha256"], digest);
    let (_, data) = archive.parse()?;
    let attrs = data.catalog_attrs;
    assert_eq!(attrs["payroll_events"]["sickness"]["priority"], "100");
    let statutory = &attrs["payroll_components"]["RK_STAT"];
    assert_eq!(statutory["group"], "RES_RKSN_2STEP");
    assert_eq!(attrs["payroll_districts"]["51"]["coefficient_bps"], "14000");
    let missing = payroll_attributes("{}").expect_err("missing rule groups");
    assert_eq!(missing.status, 422);
    Ok(())
}
