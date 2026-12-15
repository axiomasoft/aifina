//! Stable tool vocabulary. Internal controls and the approval capability are never advertised.
use arc_swap::ArcSwap;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Frozen logical order, independent of the enabled profile.
pub const SCHEMA: [&str; 16] = [
    "app.discover_capabilities",
    "app.describe_schema",
    "ui.navigate",
    "ui.open_report",
    "ui.apply_filter",
    "ui.prefill_form",
    "ui.highlight_control",
    "data.run_semantic_query",
    "data.get_entity",
    "data.search_entities",
    "data.export_report",
    "doc.stage_draft",
    "doc.propose_commit",
    "copilot.run_month_close_checks",
    "copilot.simulate_what_if",
    "copilot.check_counterparty_risk",
];
/// The inline renderer supplements the frozen vocabulary.
pub const ACTIVE: [&str; 8] = [
    SCHEMA[0],
    SCHEMA[7],
    SCHEMA[9],
    SCHEMA[2],
    SCHEMA[3],
    "ui.render_inline_table",
    SCHEMA[11],
    SCHEMA[12],
];
/// Trusted UI only.
pub const COMMIT: &str = "app.commit_approved";

fn fields(name: &str) -> &'static [(&'static str, &'static str)] {
    match name {
        "app.discover_capabilities" => &[],
        "data.search_entities" => &[("query", "string")],
        "data.run_semantic_query" => &[("viewKey", "string"), ("filters", "object")],
        "doc.stage_draft" => &[("draft", "object")],
        "doc.propose_commit" => &[("docId", "string")],
        "ui.render_inline_table" => &[
            ("viewKey", "string"),
            ("filters", "object"),
            ("screenEpoch", "string"),
        ],
        _ => &[("target", "string"), ("screenEpoch", "string")],
    }
}

/// Validate callers against the same closed schemas used in discovery.
pub fn accepts(name: &str, args: &Value) -> bool {
    let schema = fields(name);
    let extra = usize::from(name == "ui.render_inline_table" && args["narrative"].is_string());
    args.as_object().is_some_and(|o| {
        o.len() == schema.len() + extra
            && schema.iter().all(|&(key, kind)| match kind {
                "object" => args[key].is_object(),
                _ => args[key].as_str().is_some_and(|s| !s.trim().is_empty()),
            })
    })
}

/// Use the host catalog's checked wire mapper.
pub fn discovery<E>(wire_name: impl Fn(&str) -> Result<String, E>) -> Result<impl Serialize, E> {
    let mut tools = Vec::new();
    for name in ACTIVE {
        let mut properties = serde_json::Map::new();
        for &(key, kind) in fields(name) {
            properties.insert(key.into(), json!({"type":kind}));
        }
        let required: Vec<_> = properties.keys().cloned().collect();
        if name == "ui.render_inline_table" {
            properties.insert("narrative".into(), json!({"type":"string"}));
        }
        tools.push(json!({
 "name":wire_name(name)?,
 "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false}
 }));
    }
    Ok(json!({"tools":tools}))
}

/// Screen or report key to the ability checked on the current PDP snapshot.
pub type Manifest = BTreeMap<String, String>;
/// Readers see a complete revision even during a manifest refresh.
#[derive(Default)]
pub struct UiManifestIndex(pub ArcSwap<Manifest>);
