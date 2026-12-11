//! Detail-split primary document review with a keyboard-first posting workflow.
use super::{AxfBinding, page};
use crate::axf_compiler::{AxfCompiler, CompiledShell, ShellCommand, ShellPersona};
use aifina_core::ProblemDetails;
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;

/// Stable navigation metadata. Posting is declared on the filtered command toolbar itself.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchKeyboard {
    layout: &'static str,
    modes: [&'static str; 2],
    palette: &'static str,
    section_chords: BTreeMap<&'static str, &'static str>,
    inline_lookup: &'static str,
}

/// Resolve the chief accountant's scan, form, posting previews and scoped command toolbar.
pub fn chief_workbench_schema(compiler: &AxfCompiler<'_>) -> Result<CompiledShell, ProblemDetails> {
    let source = json!({"component":"AfSection","id":"source_pane","title":"Source document","children":[
        {"component":"AfField","id":"scan","fieldKind":"ref","bind":"/scan","label":"Original scan","readonlyIf":"true","focusOrder":1},
        {"component":"AfField","id":"ocr_boxes","fieldKind":"text","bind":"/ocr_bbox_json","label":"OCR bounding boxes","readonlyIf":"true"}
    ]});
    // Each book has a separate read capability: hiding one grid also removes its query.
    let preview = |ledger: &str| {
        json!({
            "component":"AfDataGrid","id":format!("{ledger}_preview"),
            "queryRef":format!("studio.posting_preview.{ledger}"),
            "columns":[
                {"key":"debit_account","title":format!("{} debit", ledger.to_uppercase()),"kind":"ref"},
                {"key":"credit_account","title":"Credit","kind":"ref"},
                {"key":"amount","title":"Amount","kind":"money"}
            ]
        })
    };
    let details = json!({"component":"AfSection","id":"detail_pane","title":"Primary document","children":[
        {"component":"AfForm","id":"header","columns":2,"children":[
            {"component":"AfField","id":"doc_date","fieldKind":"date","bind":"/date","label":"Document date","focusOrder":2},
            {"component":"AfField","id":"doc_number","fieldKind":"text","bind":"/number","label":"Document number","focusOrder":3}
        ]},
        {"component":"AfDataGrid","id":"primary_lines","queryRef":"docs.primary","columns":[
            {"key":"description","title":"Description","kind":"text"},{"key":"amount","title":"Amount","kind":"money"}
        ]},
        preview("rsbu"), preview("mgmt")
    ]});
    let toolbar = json!({"component":"AfToolbar","id":"posting_toolbar","actions":[
        {"actionId":"post_primary","label":"Post document","emphasis":"primary","command":ShellCommand::PostPrimary,"shortcut":"Ctrl+Enter"}
    ]});
    let keyboard = WorkbenchKeyboard {
        layout: "detail-split",
        modes: ["GridNavMode", "CellEditMode"],
        palette: "Ctrl+K",
        section_chords: BTreeMap::from([
            ("G O", "overview"),
            ("G B", "bank"),
            ("G D", "documents"),
            ("G R", "reports"),
            ("G T", "tax"),
        ]),
        inline_lookup: "F4",
    };
    compiler.compile(
        page(
            ShellPersona::ChiefAccountant,
            "Chief Accountant Workbench",
            json!([source, details, toolbar]),
        )?,
        BTreeMap::from([("page_root".into(), AxfBinding::Workbench(keyboard))]),
        Default::default(),
    )
}
