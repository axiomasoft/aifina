//! Declarative authoring of renderer-independent UiSchemaV2 documents.
use super::catalog_guard::{CatalogGuard, SCHEMA, validate_slot};
use crate::domain::invalid;
use aifina_core::{CustomRecordId, ProblemDetails, canonicalize_jcs_bytes};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// A column in an authored data grid.
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Column {
    /// Stable query column key.
    pub key: String,
    /// Renderer label.
    pub title: String,
    /// Catalog column kind.
    pub kind: String,
}

/// Rust and YAML share this form declaration and the same output checks.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormSchema {
    schema_id: String,
    revision_id: CustomRecordId,
    entity_ref: String,
    title: String,
    #[serde(default)]
    slots: Vec<String>,
    #[serde(default)]
    nodes: Vec<Value>,
}

/// A slot contribution, ordered independently of source file or insertion order.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contribution {
    pub(crate) extension_id: String,
    #[serde(default)]
    priority: i32,
    pub(crate) slot: String,
    pub(crate) ui_nodes: Vec<Value>,
}

impl Contribution {
    pub(crate) fn order_key(&self) -> (i32, &str) {
        (self.priority, &self.extension_id)
    }
    /// Decode renderer nodes at the strict JSON boundary.
    pub fn new(
        extension_id: String,
        priority: i32,
        slot: String,
        nodes: &[u8],
    ) -> Result<Self, ProblemDetails> {
        aifina_core::scan_json_strict(nodes).map_err(invalid)?;
        Ok(Self {
            extension_id,
            priority,
            slot,
            ui_nodes: serde_json::from_slice(nodes).map_err(invalid)?,
        })
    }
}

impl FormSchema {
    pub(crate) fn entity_ref(&self) -> &str {
        &self.entity_ref
    }

    /// Start a form with a stable schema and revision identity.
    pub fn new(schema_id: &str, revision_id: CustomRecordId, entity_ref: &str) -> Self {
        Self {
            schema_id: schema_id.into(),
            revision_id,
            entity_ref: entity_ref.into(),
            title: String::new(),
            slots: vec![],
            nodes: vec![],
        }
    }
    /// Set the form title.
    pub fn title(mut self, title: &str) -> Self {
        self.title = title.into();
        self
    }
    /// Register a named insertion point.
    pub fn slot(mut self, slot: &str) -> Self {
        self.slots.push(slot.into());
        self
    }
    /// Append a bound field.
    pub fn field(mut self, id: &str, bind: &str, kind: &str, label: &str) -> Self {
        self.nodes.push(
            json!({"id":id,"component":"AfField","bind":bind,"fieldKind":kind,"label":label}),
        );
        self
    }
    /// Append a query-backed grid.
    pub fn table(mut self, id: &str, query: &str, columns: &[Column]) -> Self {
        self.nodes
            .push(json!({"id":id,"component":"AfDataGrid","queryRef":query,"columns":columns}));
        self
    }
    /// Append a command toolbar action.
    pub fn action(mut self, id: &str, label: &str, command: &str) -> Self {
        self.nodes.push(json!({"id":format!("toolbar_{id}"),"component":"AfToolbar","actions":[{"actionId":id,"label":label,"command":command,"emphasis":"secondary"}]}));
        self
    }
    /// Emit validated RFC 8785 bytes.
    pub fn build(self) -> Result<Vec<u8>, ProblemDetails> {
        self.compose(vec![])
    }
    /// Resolve slot contributions, then check the composed tree.
    pub fn compose(self, mut extensions: Vec<Contribution>) -> Result<Vec<u8>, ProblemDetails> {
        let guard = CatalogGuard::from_schema().map_err(|e| invalid(format!("{e:?}")))?;
        let mut slots = BTreeMap::new();
        for slot in &self.slots {
            validate_slot(slot)?;
            if slots.insert(slot, Vec::new()).is_some() {
                return Err(invalid("Duplicate slot"));
            }
        }
        extensions.sort_by(|a, b| a.order_key().cmp(&b.order_key()));
        let mut seen = BTreeSet::new();
        for ext in extensions {
            validate_slot(&ext.slot)?;
            if ext.extension_id.is_empty() || !seen.insert((ext.slot.clone(), ext.extension_id)) {
                return Err(invalid("Duplicate or empty slot extension identity"));
            }
            slots
                .get_mut(&ext.slot)
                .ok_or_else(|| invalid("Form does not declare slot"))?
                .extend(ext.ui_nodes);
        }
        let mut children = Vec::new();
        if !self.nodes.is_empty() {
            children.push(json!({"id":"form_body","component":"AfSection","title":self.title,"children":self.nodes}));
        }
        for (i, (slot, nodes)) in slots.into_iter().enumerate() {
            if !nodes.is_empty() {
                children.push(json!({"id":format!("slot_{i}"),"component":"AfSection","title":slot,"children":nodes}));
            }
        }
        let mut root = json!({"id":"page_root","component":"AfPage","children":children});
        // UiSchemaV2 reserves its two-segment dashboard insertion point on the page itself.
        let mut named_slots = self.slots;
        if let Some(i) = named_slots.iter().position(|s| s == "dashboard.top") {
            root["slot"] = json!(named_slots.remove(i));
        }
        guard.composition(std::slice::from_ref(&root), None, 2, 1)?;
        let doc = json!({"schemaVersion":"aifina.ui/v2","schemaId":self.schema_id,"revisionId":self.revision_id,"entityRef":self.entity_ref,
            "title":self.title,"brandOklch":["0.62","0.14","245"],"namedSlots":named_slots,"root":root});
        static VALIDATOR: OnceLock<Result<jsonschema::Validator, String>> = OnceLock::new();
        let validator = VALIDATOR
            .get_or_init(|| {
                let schema: Value = serde_json::from_str(SCHEMA).map_err(|e| e.to_string())?;
                jsonschema::draft202012::new(&schema).map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(invalid)?;
        validator.validate(&doc).map_err(invalid)?;
        canonicalize_jcs_bytes(&doc).map_err(invalid)
    }
}

/// Build the approval drawer against the serialized HITL proposal. Only the proposed
/// amount is editable. The server verifies the selected action and resulting plan.
pub fn hitl_approval_drawer(revision_id: CustomRecordId) -> Result<Vec<u8>, ProblemDetails> {
    let mut form = FormSchema::new("hitl.approval_drawer", revision_id, "hitl.proposal")
        .title("Review proposed change")
        .field("ability", "/abilityKey", "text", "Operation")
        .field("target", "/targetId", "text", "Target record")
        .field("revision", "/revision", "text", "Revision")
        .field("before", "/preview/before", "money", "Current amount")
        .field("rounding", "/preview/roundingMode", "enum", "Rounding rule")
        .field("numerator", "/preview/rate/num", "text", "Rate numerator")
        .field(
            "denominator",
            "/preview/rate/den",
            "text",
            "Rate denominator",
        );
    for node in &mut form.nodes {
        node["readonlyIf"] = json!("true");
    }
    form.field("after", "/preview/after", "money", "Proposed amount")
        .action("approve", "Approve", "hitl.approve")
        .action("reject", "Reject", "hitl.reject")
        .action(
            "edit_and_commit",
            "Commit edited amount",
            "hitl.edit_and_commit",
        )
        .build()
}

#[test]
fn hitl_approval_drawer_ui_schema_v2() -> Result<(), Box<dyn std::error::Error>> {
    use aifina_core::{CurrencyCode, Money, RoundingMode};
    use aifina_ports::StructuredDiffPreview;
    let bytes = hitl_approval_drawer(CustomRecordId::generate())?;
    let schema: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(schema["schemaId"], "hitl.approval_drawer");
    assert_eq!(schema["schemaVersion"], "aifina.ui/v2");
    assert_eq!(canonicalize_jcs_bytes(&schema)?, bytes);
    let entity = json!({"preview": StructuredDiffPreview {
        before: Money::new(1200, CurrencyCode::EUR)?,
        after: Money::new(1225, CurrencyCode::EUR)?,
        rounding_mode: RoundingMode::HalfUp,
        rate: None,
    }});
    let nodes = schema["root"]["children"][0]["children"]
        .as_array()
        .ok_or("missing drawer fields")?;
    for (id, minor) in [("before", "1200"), ("after", "1225")] {
        let field = nodes
            .iter()
            .find(|n| n["id"] == id)
            .ok_or("missing money field")?;
        assert_eq!(field["fieldKind"], "money");
        assert_eq!(
            entity.pointer(field["bind"].as_str().ok_or("missing binding")?),
            Some(&json!({"minor":minor,"currency":"EUR"}))
        );
    }
    let actions: Vec<_> = nodes
        .iter()
        .filter_map(|n| n["actions"][0]["command"].as_str())
        .collect();
    assert_eq!(
        actions,
        ["hitl.approve", "hitl.reject", "hitl.edit_and_commit"]
    );
    Ok(())
}
