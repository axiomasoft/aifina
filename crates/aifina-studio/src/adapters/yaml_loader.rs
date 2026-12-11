//! Load studio/*.aifina.yaml declarations through the shared Rust form builder.
use crate::{
    domain::invalid,
    domain::schema_builder::{Contribution, FormSchema},
};
use aifina_core::{Money, ProblemDetails, RoundingMode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

/// Schema-level declaration of an additive module link (no database row IDs yet).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkDefinition {
    /// Logical extension table name.
    pub table: String,
    /// Link field on the target.
    pub field: String,
    /// Referenced qualified entity.
    #[serde(rename = "ref")]
    pub reference: String,
    /// Whether this relation is mandatory.
    pub required: bool,
}
#[derive(Deserialize)]
struct Extension {
    target: String,
    module_link: LinkDefinition,
    #[serde(flatten)]
    contribution: Contribution,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    form: FormSchema,
    #[serde(default)]
    extend: Vec<Extension>,
    minimum: Option<Minimum>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Minimum {
    min_minor: String,
    currency: String,
    rounding_mode: RoundingMode,
}

/// Validated form bytes and typed extension metadata.
pub struct LoadedForm {
    /// Canonical renderer document.
    pub jcs: Vec<u8>,
    /// Optional monetary floor and explicit rounding policy.
    pub minimum: Option<(Money, RoundingMode)>,
    /// Qualified target and logical relation definitions.
    pub links: Vec<(String, LinkDefinition)>,
}

/// Parse one YAML document without allowing scalar coercion across the money boundary.
pub fn load(text: &str) -> Result<LoadedForm, ProblemDetails> {
    let value: Value = oneyaml::from_str(text).map_err(invalid)?;
    let checked: Value = serde_saphyr::from_str(text).map_err(invalid)?;
    if value != checked {
        return Err(invalid("YAML parsers disagree on scalar types"));
    }
    aifina_core::scan_json_strict(&serde_json::to_vec(&value).map_err(invalid)?)
        .map_err(invalid)?;
    crate::domain::catalog_guard::reject_xpath(&value)?;
    let mut source: Source = serde_json::from_value(value).map_err(invalid)?;
    let minimum = source
        .minimum
        .map(|m| {
            serde_json::from_value(json!({"minor":m.min_minor,"currency":m.currency}))
                .map(|money| (money, m.rounding_mode))
        })
        .transpose()
        .map_err(invalid)?;
    let mut links = vec![];
    let mut extensions = vec![];
    source
        .extend
        .sort_by(|a, b| a.contribution.order_key().cmp(&b.contribution.order_key()));
    for ext in source.extend {
        let link = &ext.module_link;
        let ident = |s: &str| {
            s.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        };
        let qualified = |s: &str| s.contains('.') && s.split('.').all(ident);
        if ext.target != source.form.entity_ref()
            || !qualified(&ext.target)
            || !qualified(&link.reference)
            || !ident(&link.field)
            || !link
                .table
                .strip_prefix("cst_link_")
                .is_some_and(|s| ident(s) && s.len() <= 54)
        {
            return Err(invalid("Invalid module_link definition"));
        }
        extensions.push(ext.contribution);
        links.push((ext.target, ext.module_link));
    }
    Ok(LoadedForm {
        jcs: source.form.compose(extensions)?,
        minimum,
        links,
    })
}

/// Load a single studio authoring file.
pub fn load_file(path: &Path) -> Result<LoadedForm, ProblemDetails> {
    if !path
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.ends_with(".aifina.yaml"))
        || !path.parent().is_some_and(|p| p.ends_with("studio"))
    {
        return Err(invalid("Expected studio/*.aifina.yaml"));
    }
    load(&std::fs::read_to_string(path).map_err(invalid)?)
}
