//! MCP catalog identities, wire-name encoding and tool descriptor invariants.
mod arguments;
pub(super) mod context_keys;
mod domain_128_tools;
mod federation_6_tools;
mod scenario_schema;
pub use arguments::{ArgumentKind, ToolArgument};
use std::{collections::BTreeMap, sync::LazyLock};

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

    pub(super) fn in_scope(self, sibling: bool) -> bool {
        matches!(self, Self::Federation(_)) == sibling && !matches!(self, Self::Federation(4 | 5))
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

/// Business and facade FQNs use the S03.04 wire spelling. Plugin segments use a double underscore.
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
    let wire = logical.replace(
        '.',
        if logical.starts_with("aifina.") {
            "_"
        } else {
            "__"
        },
    );
    if wire.len() > 64 {
        return Err(CatalogError::InvalidName(logical.into()));
    }
    Ok(wire)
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
    /// Autonomy tier from S03.04.
    pub tier: u8,
    /// Live PDP ability.
    pub ability: &'a str,
    /// Origin of the tool declaration.
    pub provenance: &'a str,
    /// State and external effects.
    pub annotations: ToolAnnotations,
    /// Accepted input fields. All unlisted names are rejected.
    pub arguments: &'a [ToolArgument],
}

const fn declaration(
    id: ToolId,
    logical_name: &'static str,
    tier: u8,
    ability: &'static str,
    arguments: &'static [ToolArgument],
    description: &'static str,
) -> ToolDefinition<'static> {
    ToolDefinition {
        id,
        logical_name,
        description,
        tier,
        ability,
        arguments,
        provenance: "S03.04",
        annotations: ToolAnnotations {
            read_only_hint: tier == 0,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
    }
}

impl ToolDefinition<'_> {
    /// Combine the catalog's human-only IDs with the existing ability denylist.
    pub fn ai_forbidden(&self) -> bool {
        self.id.ai_forbidden() || is_ai_forbidden_key(self.ability)
    }

    /// Enforce closed input objects and the same wire types described in the schema.
    pub fn validate_arguments(&self, args: &Value) -> Result<(), aifina_core::ProblemDetails> {
        use aifina_core::ProblemDetails;
        if self.ai_forbidden() {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                format!("MCP execution is forbidden for {}", self.logical_name),
            ));
        }
        context_keys::validate(args, "arguments")?;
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
                Some(v) => arg.kind.accepts(v),
            };
            if !valid {
                return Err(invalid());
            }
        }
        Ok(())
    }

    /// Serialize the MCP descriptor with its routing and provenance metadata.
    pub fn descriptor(&self) -> Result<impl Serialize, CatalogError> {
        self.wire_descriptor()
    }

    pub(super) fn wire_descriptor(&self) -> Result<Value, CatalogError> {
        let properties: BTreeMap<_, _> = self
            .arguments
            .iter()
            .map(|a| (a.name, a.schema()))
            .collect();
        let required: Vec<_> = self
            .arguments
            .iter()
            .filter(|a| a.required)
            .map(|a| a.name)
            .collect();
        let mut descriptor = json!({
            "name": wire_name(self.logical_name)?,
            "description": self.description,
            "inputSchema": {"type":"object","additionalProperties":false,"properties":properties,"required":required},
            "annotations": self.annotations,
            "_meta":{"id":self.id.label(),"tier":self.tier,"ability":self.ability,
                "dev.agentools/action":{
                    "sideEffect":match self.tier {0 => "read", 1 => "draft", _ => "write"},
                    "confirmation":if self.tier < 2 {"none"} else {"confirm"},
                    "idempotentCommit":self.annotations.idempotent_hint},"ai_forbidden":self.ai_forbidden(),"annotations":self.annotations},
            "x-provenance":self.provenance,
        });
        if self.id == ToolId::Federation(1) {
            descriptor["outputSchema"] =
                serde_json::from_str(federation_6_tools::SETTLEMENT_SCHEMA)
                    .map_err(|_| CatalogError::InvalidDescriptor(self.logical_name.into()))?;
            let action = &mut descriptor["_meta"]["dev.agentools/action"];
            action["side_effect"] = action["sideEffect"].clone();
            action["idempotent_commit"] = action["idempotentCommit"].clone();
        }
        // Hash the full descriptor including _meta, before inserting only the pin.
        let digest = aifina_core::jcs_sha256_hex(&descriptor)
            .map_err(|_| CatalogError::InvalidDescriptor(self.logical_name.into()))?;
        descriptor["_meta"]["com.axioma/schemaPin"] = json!(format!("sha256:{digest}"));
        Ok(descriptor)
    }
}

// The descriptor and pin depend only on this immutable declaration. User grants,
// intent and pagination stay outside the catalog.
pub(super) struct CatalogEntry<'a> {
    pub(super) definition: ToolDefinition<'a>,
    descriptor: std::sync::OnceLock<Result<Value, CatalogError>>,
}

impl CatalogEntry<'_> {
    pub(super) fn descriptor(&self) -> Result<&Value, &CatalogError> {
        self.descriptor
            .get_or_init(|| self.definition.wire_descriptor())
            .as_ref()
    }
}

/// Collision-checked catalog indexed by the exact published wire name.
pub struct ToolCatalog<'a>(BTreeMap<String, CatalogEntry<'a>>);

impl ToolCatalog<'static> {
    /// Load the validated S03.04 catalog once for both MCP entry points.
    pub fn canonical() -> Result<&'static Self, aifina_core::ProblemDetails> {
        static CATALOG: LazyLock<Result<ToolCatalog<'static>, CatalogError>> =
            LazyLock::new(|| {
                ToolCatalog::new(
                    domain_128_tools::TOOLS
                        .into_iter()
                        .chain(federation_6_tools::TOOLS),
                )
            });
        CATALOG.as_ref().map_err(|e| {
            aifina_core::ProblemDetails::from_code("aifina.internal.unexpected", e.to_string())
        })
    }
}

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
                        || context_keys::reserved(arg.name)
                        || !fields.insert(arg.name)
                })
            {
                return Err(CatalogError::InvalidDescriptor(name));
            }
            if tools
                .insert(
                    name.clone(),
                    CatalogEntry {
                        definition: tool,
                        descriptor: Default::default(),
                    },
                )
                .is_some()
            {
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
        self.entries().map(|(key, entry)| (key, &entry.definition))
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = (&str, &CatalogEntry<'a>)> {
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
                authorized: t.id.in_scope(false)
                    && !t.ai_forbidden()
                    && snapshot.has_effective_ability(t.ability),
                tool: t,
            }),
            intent,
            limit,
        )
    }

    /// Resolve a wire identity at the call boundary.
    pub fn get(&self, name: &str) -> Option<&ToolDefinition<'a>> {
        self.0.get(name).map(|entry| &entry.definition)
    }
}

#[cfg(test)]
mod tests;
