//! F01 settlement descriptor and scrubbed response contract.
use aifina_api::mcp::catalog::ToolCatalog;
use aifina_core::{canonicalize_jcs_string, jcs_sha256_hex};
use serde_json::Value;

const NAME: &str = "aifina_federation_get_deal_settlement_status";
const SCHEMA: &str = include_str!("../../../contracts/schemas/f01-deal-settlement.v1.schema.json");
const GOLDEN: &str = r#"{"advanceLockApplied":true,"advanceLockRate":"91.80","asOfUtc":"2026-12-14T10:00:00Z","currency":"RUB","dealUuid":"01945000-0000-7000-8000-000000000007","invoicedMinor":"15000000","invoices":[{"docId":"doc_01JFX000000000000000000099","paidMinor":"9000000","status":"partially_paid","totalMinor":"15000000"}],"orgId":"org_01JFX000000000000000000001","outstandingMinor":"6000000","paidMinor":"9000000","schema_version":"aifina.federation.f01_settlement_status.v1","settlementState":"partially_paid"}"#;
type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn settlement_descriptor_keeps_metadata_in_pin() -> TestResult {
    let tool = ToolCatalog::canonical()?.get(NAME).ok_or("missing F01")?;
    let mut descriptor = serde_json::to_value(tool.descriptor()?)?;
    let pinned: Vec<Value> = serde_json::from_str(include_str!(
        "../../../contracts/seams/sibling_pinned_mcp_tools.jcs.json"
    ))?;
    assert_eq!(descriptor, pinned[0]);
    assert_eq!(
        descriptor["outputSchema"],
        serde_json::from_str::<Value>(SCHEMA)?
    );
    let meta = descriptor["_meta"]
        .as_object_mut()
        .ok_or("missing metadata")?;
    let pin = meta.remove("com.axioma/schemaPin").ok_or("missing pin")?;
    assert_eq!(pin, format!("sha256:{}", jcs_sha256_hex(&descriptor)?));
    Ok(())
}

#[test]
fn settlement_golden_preserves_minor_units_and_canonical_bytes() -> TestResult {
    let settlement: Value = serde_json::from_str(GOLDEN)?;
    let schema: Value = serde_json::from_str(SCHEMA)?;
    let validator = jsonschema::validator_for(&schema)?;
    assert!(validator.is_valid(&settlement));
    assert_eq!(settlement["outstandingMinor"], "6000000");
    assert_eq!(canonicalize_jcs_string(&settlement)?, GOLDEN);
    assert_eq!(
        jcs_sha256_hex(&settlement)?,
        "08026ba35cf4ac435a82c58bb56b762dd971dd446420d778f23a262f3ccb9d65"
    );
    Ok(())
}
