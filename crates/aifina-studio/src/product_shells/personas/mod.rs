//! Built-in AXF shells and their renderer-neutral data contracts.
pub mod chief_workbench_schema;
pub mod owner_cockpit_schema;

pub use chief_workbench_schema::chief_workbench_schema;
pub use owner_cockpit_schema::owner_cockpit_schema;

use crate::axf_compiler::{ShellPersona, invalid};
use aifina_core::{PrefixedUlid, ProblemDetails};
use aifina_ports::UiSchemaDocument;
use chief_workbench_schema::WorkbenchKeyboard;
use owner_cockpit_schema::{AxfNarrativeData, AxfSignalData};
use serde::Serialize;
use serde_json::{Value, json};

/// Data outside the closed Managed Forms component schema, keyed by component ID.
#[derive(Debug, Serialize)]
#[serde(tag = "kind")]
pub enum AxfBinding {
    /// Template-generated overview.
    AxfNarrativeData(AxfNarrativeData),
    /// KPI with a comparison and resolved semantic intent.
    AxfSignalData(AxfSignalData),
    /// Keyboard navigation and split-view layout.
    Workbench(WorkbenchKeyboard),
}

impl AxfBinding {
    // The forecast narrative contains both the median cash outcome and the ENP reserve.
    pub(crate) fn required_nodes(&self) -> &[&str] {
        match self {
            Self::AxfNarrativeData(_) => &[
                "signal_strip",
                "forecast_minimum_card",
                "forecast_minimum",
                "tax_reserve_card",
                "tax_reserve",
            ],
            Self::AxfSignalData(_) | Self::Workbench(_) => &[],
        }
    }
}

// Both built-in revisions are immutable. Changes to a template require a new revision.
fn page(
    persona: ShellPersona,
    title: &str,
    children: Value,
) -> Result<UiSchemaDocument, ProblemDetails> {
    let key = persona.form_key();
    let revision = match persona {
        ShellPersona::Owner => 1,
        ShellPersona::ChiefAccountant => 2,
    };
    let schema_json = json!({
        "schemaVersion":"aifina.ui/v2", "schemaId":key,
        "revisionId":PrefixedUlid::from_parts("cst", 1, 0, revision).map_err(invalid)?,
        "title":title,"entityRef":key,"brandOklch":["0.62","0.14","245"],
        "cognitiveBudget":{"maxSections":9,"maxContainerDepth":2,"maxPrimaryActions":1,"allowModalOnModal":false},
        "root":{"component":"AfPage","id":"page_root","children":children}
    });
    Ok(UiSchemaDocument {
        form_key: key.into(),
        version: 1,
        schema_sha256: String::new(),
        schema_json,
    })
}

/// Built-in month-close and scenario analysis forms.
pub mod copilot_schemas;
