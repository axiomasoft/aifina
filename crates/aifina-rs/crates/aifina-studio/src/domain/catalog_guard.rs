//! Component membership and nesting rules from the managed forms schema.
use std::collections::{BTreeMap, BTreeSet};

use aifina_ports::UiSchemaDocument;
use serde_json::Value;

const SCHEMA: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../plan/examples/schemas/ui-schema-v2.schema.json"
));

/// Closed component catalog, including the permitted child counts per container.
pub struct CatalogGuard(BTreeMap<String, ChildRule>);

#[derive(Default)]
struct ChildRule {
    components: BTreeSet<String>,
    minimum: usize,
    maximum: Option<usize>,
}

/// A schema definition or UI node violated the component contract.
#[derive(Debug, PartialEq, Eq)]
pub enum CatalogError {
    /// The bundled schema has an inconsistent catalog.
    InvalidCatalog,
    /// The root of a form must be an AfPage.
    InvalidRoot,
    /// The component is absent from the closed catalog.
    UnknownComponent,
    /// The supplied parent cannot contain this child.
    IllegalEdge,
    /// A container or leaf has invalid children.
    InvalidChildren,
}

impl CatalogGuard {
    /// Extract the catalog directly from the canonical schema.
    pub fn from_schema() -> Result<Self, CatalogError> {
        let schema: Value =
            serde_json::from_str(SCHEMA).map_err(|_| CatalogError::InvalidCatalog)?;
        let defs = schema["$defs"]
            .as_object()
            .ok_or(CatalogError::InvalidCatalog)?;
        let mut rules = BTreeMap::new();
        for def in defs.values() {
            let properties = &def["properties"];
            let Some(name) = properties["component"]["const"].as_str() else {
                continue;
            };
            let mut rule = ChildRule::default();
            if let Some(children) = properties.get("children") {
                rule.minimum = children["minItems"]
                    .as_u64()
                    .and_then(|v| usize::try_from(v).ok())
                    .ok_or(CatalogError::InvalidCatalog)?;
                rule.maximum = children["maxItems"]
                    .as_u64()
                    .and_then(|v| usize::try_from(v).ok());
                for child in children["items"]["oneOf"]
                    .as_array()
                    .ok_or(CatalogError::InvalidCatalog)?
                {
                    let reference = child["$ref"]
                        .as_str()
                        .and_then(|s| s.strip_prefix('#'))
                        .and_then(|path| schema.pointer(path))
                        .ok_or(CatalogError::InvalidCatalog)?;
                    let name = reference["properties"]["component"]["const"]
                        .as_str()
                        .ok_or(CatalogError::InvalidCatalog)?;
                    rule.components.insert(name.to_owned());
                }
            }
            rules.insert(name.to_owned(), rule);
        }
        if rules.len() != 12 || rules.values().map(|r| r.components.len()).sum::<usize>() != 31 {
            return Err(CatalogError::InvalidCatalog);
        }
        Ok(Self(rules))
    }

    /// Check the root and every nesting edge of a resolved UI schema.
    pub fn validate_document(&self, document: &UiSchemaDocument) -> Result<(), CatalogError> {
        self.validate_root(&document.schema_json["root"])
    }

    /// Check the component tree in a UiSchemaV2 root.
    fn validate_root(&self, root: &Value) -> Result<(), CatalogError> {
        if root["component"].as_str() != Some("AfPage") {
            return Err(CatalogError::InvalidRoot);
        }
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            let rule = node["component"]
                .as_str()
                .and_then(|c| self.0.get(c))
                .ok_or(CatalogError::UnknownComponent)?;
            match node.get("children") {
                None if rule.components.is_empty() => (),
                Some(Value::Array(children))
                    if !rule.components.is_empty()
                        && children.len() >= rule.minimum
                        && rule.maximum.is_none_or(|max| children.len() <= max) =>
                {
                    for child in children {
                        let name = child["component"]
                            .as_str()
                            .filter(|s| self.0.contains_key(*s))
                            .ok_or(CatalogError::UnknownComponent)?;
                        if !rule.components.contains(name) {
                            return Err(CatalogError::IllegalEdge);
                        }
                        pending.push(child);
                    }
                }
                _ => return Err(CatalogError::InvalidChildren),
            }
        }
        Ok(())
    }
}
