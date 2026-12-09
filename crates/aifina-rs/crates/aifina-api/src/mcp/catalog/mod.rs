//! MCP catalog identities, wire-name encoding and tool descriptor invariants.
use std::collections::BTreeMap;

use aifina_authz::is_ai_forbidden_key;
use serde::Serialize;
use serde_json::{Value, json};
use thiserror::Error;

/// Stable ordinal in the canonical business catalog or federation facade namespace.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum ToolId {
    /// Business tool 001 through 128.
    Business(u8),
    /// Federation facade F01 through F06.
    Federation(u8),
}

impl ToolId {
    /// Human-only operations remain unavailable on the MCP transport.
    pub fn ai_forbidden(self) -> bool {
        matches!(self, Self::Business(id) if aifina_authz::McpToolRegistry::business_tool_ai_forbidden(id))
    }

    /// The four stable discovery anchors.
    pub fn is_anchor(self) -> bool {
        matches!(self, Self::Business(113..=116))
    }

    fn label(self) -> String {
        match self {
            Self::Business(n) => format!("{n:03}"),
            Self::Federation(n) => format!("F{n:02}"),
        }
    }
}

/// Catalog configuration errors fail admission before disclosure.
#[derive(Debug, Error)]
pub enum CatalogError {
    /// A logical name contains an empty or ambiguous namespace component.
    #[error("invalid canonical tool name: {0}")]
    InvalidName(String),
    /// Wire names must be distinct across *both* catalogs.
    #[error("duplicate MCP name: {0}")]
    DuplicateName(String),
    /// A declaration has conflicting effects or an unsafe input schema.
    #[error("invalid MCP declaration for {0}")]
    InvalidDescriptor(String),
    /// The ordinal set must cover every business and federation tool exactly once.
    #[error("catalog must contain exactly 001..128 and F01..F06")]
    InvalidIds,
}

/// Encode dot-separated canonical identifiers without collisions with component underscores.
pub fn wire_name(logical: &str) -> Result<String, CatalogError> {
    if !logical.split('.').all(|s| {
        !s.is_empty()
            && !s.starts_with('_')
            && !s.ends_with('_')
            && !s.contains("__")
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    }) {
        return Err(CatalogError::InvalidName(logical.into()));
    }
    Ok(logical.replace('.', "__"))
}

/// Effect summary shared by the client hints and the authoritative server metadata.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    /// Side-effect-free read.
    pub read_only_hint: bool,
    /// Operation may delete or overwrite user data.
    pub destructive_hint: bool,
    /// Repeating the operation has the same effect.
    pub idempotent_hint: bool,
    /// Operation interacts with an external system.
    pub open_world_hint: bool,
}

/// An audited declaration, before the live subject's permissions are applied.
#[derive(Clone, Debug)]
pub struct ToolDefinition<'a> {
    /// Stable catalog identity.
    pub id: ToolId,
    /// Dot-separated logical name.
    pub logical_name: &'a str,
    /// Human-readable purpose.
    pub description: &'a str,
    /// Live PDP ability.
    pub ability: &'a str,
    /// Origin of the tool declaration.
    pub provenance: &'a str,
    /// State and external effects.
    pub annotations: ToolAnnotations,
    /// Accepted input fields. All unlisted names are rejected.
    pub arguments: &'a [ToolArgument],
}

/// A field in a bounded tool argument object.
#[derive(Clone, Copy, Debug)]
pub struct ToolArgument {
    /// Business argument name.
    pub name: &'static str,
    /// Required on invocation.
    pub required: bool,
    /// Wire type.
    pub kind: ArgumentKind,
}

/// Supported schema primitives.
#[derive(Clone, Copy, Debug)]
pub enum ArgumentKind {
    /// UTF-8 string.
    Text,
    /// Canonical prefixed Crockford identifier.
    PrefixedUlid,
    /// ISO currency and decimal-string minor units.
    Money,
}

impl ArgumentKind {
    fn schema(self) -> Value {
        match self {
            Self::Text => json!({"type":"string"}),
            Self::PrefixedUlid => {
                json!({"type":"string","format":"PrefixedUlid","pattern":"^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$"})
            }
            Self::Money => json!({"type":"object","additionalProperties":false,
            "required":["minor","currency"],"properties":{
                "minor":{"type":"string","pattern":"^(0|-?[1-9][0-9]*)$"},
                "currency":{"type":"string","pattern":"^[A-Z]{3}$"}
            }}),
        }
    }
}

impl ToolDefinition<'_> {
    /// Combine the catalog's human-only IDs with the existing ability denylist.
    pub fn ai_forbidden(&self) -> bool {
        self.id.ai_forbidden() || is_ai_forbidden_key(self.ability)
    }

    /// Enforce closed input objects and the same wire types described in the schema.
    pub fn validate_arguments(&self, args: &Value) -> Result<(), aifina_core::ProblemDetails> {
        use aifina_core::{Money, PrefixedUlid, ProblemDetails};
        if self.ai_forbidden() {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                format!("MCP execution is forbidden for {}", self.logical_name),
            ));
        }
        aifina_authz::BoundaryFreePayloadValidator::validate_json(args, "arguments")?;
        let invalid = || {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!(
                    "arguments do not match the schema for {}",
                    self.logical_name
                ),
            )
        };
        let obj = args.as_object().ok_or_else(invalid)?;
        if obj
            .keys()
            .any(|name| !self.arguments.iter().any(|arg| arg.name == name))
        {
            return Err(invalid());
        }
        for arg in self.arguments {
            let valid = match obj.get(arg.name) {
                None => !arg.required,
                Some(v) => match arg.kind {
                    ArgumentKind::Text => v.is_string(),
                    ArgumentKind::PrefixedUlid => {
                        v.as_str().is_some_and(|s| PrefixedUlid::parse(s).is_ok())
                    }
                    ArgumentKind::Money => {
                        v.as_object().is_some_and(|m| m.len() == 2)
                            && serde_json::from_value::<Money>(v.clone()).is_ok()
                    }
                },
            };
            if !valid {
                return Err(invalid());
            }
        }
        Ok(())
    }

    /// Serialize the MCP descriptor with its routing and provenance metadata.
    pub fn descriptor(&self) -> Result<impl Serialize, CatalogError> {
        let properties: BTreeMap<_, _> = self
            .arguments
            .iter()
            .map(|a| (a.name, a.kind.schema()))
            .collect();
        let required: Vec<_> = self
            .arguments
            .iter()
            .filter(|a| a.required)
            .map(|a| a.name)
            .collect();
        Ok(json!({
            "name": wire_name(self.logical_name)?,
            "description": self.description,
            "inputSchema": {"type":"object","additionalProperties":false,"properties":properties,"required":required},
            "annotations": self.annotations,
            "_meta":{"id":self.id.label(),"ability":self.ability,"ai_forbidden":self.ai_forbidden(),"annotations":self.annotations},
            "x-provenance":self.provenance,
        }))
    }
}

/// Collision-checked catalog indexed by the exact published wire name.
pub struct ToolCatalog<'a>(BTreeMap<String, ToolDefinition<'a>>);

impl<'a> ToolCatalog<'a> {
    /// Reject ambiguous names, overlapping IDs, holes and out-of-range ordinals.
    pub fn new(
        definitions: impl IntoIterator<Item = ToolDefinition<'a>>,
    ) -> Result<Self, CatalogError> {
        let mut tools = BTreeMap::new();
        let mut ids = std::collections::BTreeSet::new();
        for tool in definitions {
            let name = wire_name(tool.logical_name)?;
            if !matches!(
                tool.id,
                ToolId::Business(1..=128) | ToolId::Federation(1..=6)
            ) || !ids.insert(tool.id)
            {
                return Err(CatalogError::InvalidIds);
            }
            let mut fields = std::collections::BTreeSet::new();
            if tool.provenance.is_empty()
                || tool.description.is_empty()
                || aifina_authz::lookup_ability(tool.ability).is_none()
                || tool.annotations.read_only_hint && tool.annotations.destructive_hint
                || tool.arguments.iter().any(|arg| {
                    arg.name.is_empty()
                        || aifina_authz::BoundaryFreePayloadValidator::is_context_arg(arg.name)
                        || !fields.insert(arg.name)
                })
            {
                return Err(CatalogError::InvalidDescriptor(name));
            }
            if tools.insert(name.clone(), tool).is_some() {
                return Err(CatalogError::DuplicateName(name));
            }
        }
        if ids.len() != 134 {
            return Err(CatalogError::InvalidIds);
        }
        Ok(Self(tools))
    }

    /// Iterate over the registered declarations.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &ToolDefinition<'a>)> {
        self.0.iter().map(|(key, value)| (key.as_str(), value))
    }

    /// Disclose only tools granted by the subject's authorization snapshot.
    pub fn disclose(
        &self,
        snapshot: &aifina_authz::SubjectSnapshot,
        intent: &str,
        limit: usize,
    ) -> Vec<&ToolDefinition<'a>> {
        use super::disclosure::{Candidate, ProgressiveDisclosureRouter};
        ProgressiveDisclosureRouter::select(
            self.iter().map(|(name, t)| Candidate {
                id: Some(t.id),
                name,
                description: t.description,
                authorized: !t.ai_forbidden() && snapshot.has_effective_ability(t.ability),
                tool: t,
            }),
            intent,
            limit,
        )
    }

    /// Resolve a wire identity at the call boundary.
    pub fn get(&self, name: &str) -> Option<&ToolDefinition<'a>> {
        self.0.get(name)
    }
}

#[test]
fn mcp_catalog_and_annotations_invariants() {
    use aifina_authz::BoundaryFreePayloadValidator;
    let ids = (1..=128)
        .map(ToolId::Business)
        .chain((1..=6).map(ToolId::Federation));
    let names: Vec<_> = ids
        .clone()
        .map(|id| format!("fixture.tool_{}", id.label()))
        .collect();
    let definitions: Vec<_> = ids
        .zip(&names)
        .map(|(id, name)| ToolDefinition {
            id,
            logical_name: name,
            description: "Input validation fixture",
            ability: "ledger.entry.read",
            provenance: "unit-test",
            annotations: ToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            arguments: &[
                ToolArgument {
                    name: "amount",
                    required: true,
                    kind: ArgumentKind::Money,
                },
                ToolArgument {
                    name: "document_id",
                    required: false,
                    kind: ArgumentKind::PrefixedUlid,
                },
            ],
        })
        .collect();
    let mut duplicated = definitions.clone();
    duplicated[128].logical_name = definitions[0].logical_name;
    assert!(matches!(
        ToolCatalog::new(duplicated),
        Err(CatalogError::DuplicateName(_))
    ));
    assert!(matches!(
        ToolCatalog::new(definitions.iter().skip(1).cloned()),
        Err(CatalogError::InvalidIds)
    ));
    let catalog = ToolCatalog::new(definitions).unwrap();
    assert_eq!(catalog.iter().count(), 134);
    for (wire, tool) in catalog.iter() {
        assert_eq!(wire.replace("__", "."), tool.logical_name);
        let desc = serde_json::to_value(tool.descriptor().unwrap()).unwrap();
        assert_eq!(desc["annotations"], desc["_meta"]["annotations"]);
        assert_eq!(desc["x-provenance"], tool.provenance);
        assert_eq!(
            desc["_meta"]["ai_forbidden"],
            matches!(tool.id, ToolId::Business(29 | 30 | 31 | 32 | 60 | 122))
        );
        assert_eq!(desc["inputSchema"]["additionalProperties"], false);
    }
    let human_only = catalog.get("fixture__tool_029").unwrap();
    assert_eq!(
        human_only
            .validate_arguments(&json!({}))
            .unwrap_err()
            .status,
        403
    );
    let tool = catalog.get("fixture__tool_001").unwrap();
    assert!(
        tool.validate_arguments(&json!({"amount":{"minor":"10","currency":"RUB"}}))
            .is_ok()
    );
    assert!(
        tool.validate_arguments(&json!({"amount":{"minor":10,"currency":"RUB"}}))
            .is_err()
    );
    assert!(
        tool.validate_arguments(
            &json!({"amount":{"minor":"0","currency":"RUB"},"document_id":"doc_bad"})
        )
        .is_err()
    );
    for key in ["org_id", "tenant_id", "on_behalf_of"] {
        assert!(
            BoundaryFreePayloadValidator::validate_json(&json!({"array":[{(key):1}]}), "").is_err()
        );
    }
    for key in ["counterparty_inn", "cost_account"] {
        assert!(BoundaryFreePayloadValidator::validate_json(&json!({(key):"ok"}), "").is_ok());
    }
}
