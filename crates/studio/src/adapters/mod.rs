//! Studio CQRS registration and product-specific persona adapters.

pub use erp_sdk_studio::adapters::{
    Draft, DraftState, EditConflictSnapshot, OrderedDispatch, OrderedEditAck, OrderedEditChange,
    OrderedEditQueue, OrderedRowSnapshot, SubmitStatus, WindowSession, dispatch, form_checkpoint,
    form_edit, grid_window, ordered_edit, paste_spreadsheet, pending_recovery, session_window,
    spreadsheet,
};

/// Product and SDK form files share one parser and validation pipeline.
pub mod yaml_loader {
    use std::path::Path;

    use aifina_core::ProblemDetails;
    pub use erp_sdk_studio::adapters::yaml_loader::{LinkDefinition, LoadedForm, load};

    /// Both file extensions are restricted to the studio directory.
    pub fn load_file(path: &Path) -> Result<LoadedForm, ProblemDetails> {
        if path.parent().is_some_and(|p| p.ends_with("studio"))
            && path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.ends_with(".aifina.yaml"))
        {
            return load(&std::fs::read_to_string(path).map_err(crate::domain::invalid)?);
        }
        erp_sdk_studio::adapters::yaml_loader::load_file(path)
    }

    #[test]
    fn product_forms_use_the_same_catalog_parser() -> Result<(), Box<dyn std::error::Error>> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../configs/payroll/studio/payroll_zup_statutory_workbench.aifina.yaml");
        assert_eq!(
            load_file(&path)?.jcs,
            load(&std::fs::read_to_string(&path)?)?.jcs
        );
        for bad in ["elsewhere/file.aifina.yaml", "studio/file.yaml"] {
            let error = load_file(Path::new(bad))
                .err()
                .ok_or("unexpected non-studio form")?;
            assert_eq!(error.detail, "Expected studio/*.axioma.yaml");
        }
        Ok(())
    }
}

/// Built-in direct-entry and journal schema used by native and web bootstrap.
pub const ACCOUNT_CARD_SCHEMA: &str = include_str!("account_card.json");

pub mod palette_search;
pub mod persona;
pub mod receipt_profile;
pub(crate) mod ux;
#[cfg(test)]
mod ux_tests;

use crate::domain::catalog_guard::CatalogGuard;
use aifina_core::{ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::{BoxFuture, UiSchemaDocument, UiSchemaProvider};

/// Resolve the same validated built-in account card on both transports.
pub struct AccountCard;

impl UiSchemaProvider for AccountCard {
    fn get_ui_schema<'a>(
        &'a self,
        _: &'a TenantCtx,
        key: &'a str,
    ) -> BoxFuture<'a, Result<UiSchemaDocument, ProblemDetails>> {
        Box::pin(async move {
            if key != "ledger.manual_memo" {
                return Err(
                    ProblemDetails::from_code("aifina.studio.unknown_schema", key).with_status(404),
                );
            }
            let invalid = |e: String| {
                ProblemDetails::from_code("aifina.studio.invalid_schema", e).with_status(500)
            };
            let schema_json =
                serde_json::from_str(ACCOUNT_CARD_SCHEMA).map_err(|e| invalid(e.to_string()))?;
            let document = UiSchemaDocument {
                form_key: key.to_owned(),
                version: 1,
                schema_sha256: jcs_sha256_hex(&schema_json).map_err(|e| invalid(e.to_string()))?,
                schema_json,
            };
            CatalogGuard::from_schema()
                .map_err(|e| invalid(format!("{e:?}")))?
                .validate_renderer_document(&document)?;
            Ok(document)
        })
    }
}
