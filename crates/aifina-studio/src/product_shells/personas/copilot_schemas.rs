//! Renderer-neutral copilot forms built from the managed component catalog.
use crate::domain::schema_builder::{Column, FormSchema};
use aifina_core::{CustomRecordId, ProblemDetails};

fn columns(spec: &[(&str, &str, &str)]) -> Vec<Column> {
    spec.iter()
        .map(|&(key, title, kind)| Column {
            key: key.into(),
            title: title.into(),
            kind: kind.into(),
        })
        .collect()
}

/// Build the audit findings and before/after trial balance for month close.
pub fn month_close_copilot(revision: CustomRecordId) -> Result<Vec<u8>, ProblemDetails> {
    let key = "analytics.month_close_copilot";
    FormSchema::new(key, revision, key)
        .title("Month close")
        .table(
            "findings",
            "analytics.month_close_findings",
            &columns(&[
                ("rule_code", "Check", "text"),
                ("severity", "Severity", "text"),
                ("object_ref", "Record", "ref"),
                ("message", "Finding", "text"),
            ]),
        )
        .table(
            "balances",
            "analytics.month_close_osv",
            &columns(&[
                ("account", "Account", "ref"),
                ("before", "Before close", "money"),
                ("after", "After close", "money"),
            ]),
        )
        .build()
}

/// Build projected ledger changes and the comparison of tax regimes.
pub fn cfo_whatif(revision: CustomRecordId) -> Result<Vec<u8>, ProblemDetails> {
    let key = "analytics.cfo_whatif";
    FormSchema::new(key, revision, key)
        .title("CFO scenario")
        .field("scenario", "/scenario", "enum", "Scenario")
        .table(
            "projection",
            "analytics.whatif_projection",
            &columns(&[
                ("account", "Account", "ref"),
                ("before", "Baseline", "money"),
                ("after", "Projected", "money"),
            ]),
        )
        .table(
            "tax_matrix",
            "analytics.whatif_tax_matrix",
            &columns(&[
                ("regime", "Tax regime", "text"),
                ("tax", "Projected tax", "money"),
            ]),
        )
        .build()
}

#[test]
fn copilot_studio_schemas_catalog_guard_smoke() -> Result<(), Box<dyn std::error::Error>> {
    use crate::domain::catalog_guard::CatalogGuard;
    use aifina_core::jcs_sha256_hex;
    use aifina_ports::UiSchemaDocument;

    let guard = CatalogGuard::from_schema().map_err(|e| format!("{e:?}"))?;
    for (key, bytes) in [
        (
            "analytics.month_close_copilot",
            month_close_copilot(CustomRecordId::generate())?,
        ),
        (
            "analytics.cfo_whatif",
            cfo_whatif(CustomRecordId::generate())?,
        ),
    ] {
        let schema_json: serde_json::Value = serde_json::from_slice(&bytes)?;
        assert_eq!(schema_json["schemaVersion"], "aifina.ui/v2");
        assert_eq!(schema_json["schemaId"], key);
        guard
            .validate_document(&UiSchemaDocument {
                form_key: key.into(),
                version: 1,
                schema_sha256: jcs_sha256_hex(&schema_json)?,
                schema_json,
            })
            .map_err(|e| format!("{e:?}"))?;
    }
    Ok(())
}
