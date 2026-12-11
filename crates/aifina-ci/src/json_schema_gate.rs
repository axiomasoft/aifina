//! JSON Schema Draft 2020-12 Conformance Gate (`json_schema_gate`) built over `jsonschema`.

use std::path::Path;

use jsonschema::{Draft, Validator};
use serde_json::{Value, json};
use walkdir::WalkDir;

use crate::{CiError, read_utf8_file};

/// Validates a JSON instance against a JSON Schema Draft 2020-12 document using `jsonschema`.
pub fn validate_instance_against_schema(schema: &Value, instance: &Value) -> Result<(), CiError> {
    let validator = Validator::options()
        .with_draft(Draft::Draft202012)
        .build(schema)
        .map_err(|e| {
            CiError::SchemaValidation(format!("failed to compile Draft 2020-12 schema: {e}"))
        })?;
    let errors: Vec<String> = validator
        .iter_errors(instance)
        .map(|err| format!("{} at {}", err, err.instance_path))
        .collect();
    if !errors.is_empty() {
        return Err(CiError::SchemaValidation(errors.join("; ")));
    }
    Ok(())
}

/// Runs the JSON Schema Draft 2020-12 conformance gate across all schemas in `plan/examples/schemas/*.schema.json`
/// (compiling every schema, validating every schema's embedded positive `"examples"`, and running
/// positive + negative conformance checks on canonical schemas).
pub fn run_json_schema_gate(repo_root: &Path) -> Result<usize, CiError> {
    let schemas_dir = repo_root.join("plan/examples/schemas");
    if !schemas_dir.is_dir() {
        return Err(CiError::SchemaValidation(format!(
            "missing schemas directory `{}`",
            schemas_dir.display()
        )));
    }

    let mut schema_files = Vec::new();
    for entry in WalkDir::new(&schemas_dir).max_depth(1) {
        let entry = entry.map_err(|e| CiError::SchemaValidation(e.to_string()))?;
        let path = entry.path();
        if entry.file_type().is_file()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".schema.json"))
        {
            schema_files.push(path.to_path_buf());
        }
    }
    schema_files.sort();
    if schema_files.len() < 4 {
        return Err(CiError::SchemaValidation(format!(
            "expected at least 4 schemas in `{}`, found {}",
            schemas_dir.display(),
            schema_files.len()
        )));
    }

    for schema_path in &schema_files {
        let raw = read_utf8_file(schema_path)?;
        let schema: Value = serde_json::from_str(&raw).map_err(|e| CiError::Json {
            path: schema_path.display().to_string(),
            detail: e.to_string(),
        })?;
        let validator = Validator::options()
            .with_draft(Draft::Draft202012)
            .build(&schema)
            .map_err(|e| {
                CiError::SchemaValidation(format!(
                    "schema `{}` failed Draft 2020-12 compile: {e}",
                    schema_path.display()
                ))
            })?;

        if let Some(examples) = schema.get("examples").and_then(Value::as_array) {
            for (idx, example) in examples.iter().enumerate() {
                if let Err(err) = validator.validate(example) {
                    return Err(CiError::SchemaValidation(format!(
                        "schema `{}` example[{idx}] failed validation: {err}",
                        schema_path.display()
                    )));
                }
            }
        }
    }

    // Mandatory positive + negative conformance probes on core schemas:
    verify_mcp_negative_probes(&schemas_dir.join("mcp-tool-descriptor.v1.schema.json"))?;
    verify_atcp_negative_probes(&schemas_dir.join("atcp-v2-manifest.schema.json"))?;
    verify_ui_schema_negative_probes(&schemas_dir.join("ui-schema-v2.schema.json"))?;
    verify_entitlement_negative_probes(
        &schemas_dir.join("axioma-entitlement-envelope.v1.schema.json"),
    )?;

    Ok(schema_files.len())
}

fn load_schema(path: &Path) -> Result<Value, CiError> {
    let raw = read_utf8_file(path)?;
    serde_json::from_str(&raw).map_err(|e| CiError::Json {
        path: path.display().to_string(),
        detail: e.to_string(),
    })
}

fn assert_rejected(schema: &Value, bad_instance: &Value, label: &str) -> Result<(), CiError> {
    if validate_instance_against_schema(schema, bad_instance).is_ok() {
        return Err(CiError::SchemaValidation(format!(
            "negative schema fixture `{label}` was unexpectedly accepted"
        )));
    }
    Ok(())
}

fn verify_mcp_negative_probes(path: &Path) -> Result<(), CiError> {
    let schema = load_schema(path)?;
    let base_example = schema
        .get("examples")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .cloned()
        .ok_or_else(|| CiError::SchemaValidation("mcp schema missing example[0]".to_owned()))?;

    // Positive check
    validate_instance_against_schema(&schema, &base_example)?;

    // Negative 1: forbidden `company_id` context argument in MCP inputSchema
    let mut bad_company = base_example.clone();
    if let Some(props) = bad_company
        .get_mut("inputSchema")
        .and_then(|s| s.get_mut("properties"))
        .and_then(Value::as_object_mut)
    {
        props.insert("company_id".to_owned(), json!({ "type": "string" }));
    }
    assert_rejected(&schema, &bad_company, "mcp_forbidden_company_id")?;

    // Negative 2: annotations.readOnlyHint <-> _meta sideEffect mismatch
    let mut bad_mismatch = base_example.clone();
    if let Some(ann) = bad_mismatch
        .get_mut("annotations")
        .and_then(Value::as_object_mut)
    {
        ann.insert("readOnlyHint".to_owned(), Value::Bool(false));
    }
    assert_rejected(&schema, &bad_mismatch, "mcp_annotations_meta_mismatch")?;

    // Negative 3: additionalProperties violation
    let mut bad_extra = base_example;
    if let Some(obj) = bad_extra.as_object_mut() {
        obj.insert("unexpectedTopField".to_owned(), json!(true));
    }
    assert_rejected(&schema, &bad_extra, "mcp_additional_properties")?;
    Ok(())
}

fn verify_atcp_negative_probes(path: &Path) -> Result<(), CiError> {
    let schema = load_schema(path)?;
    let base_example = schema
        .get("examples")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .cloned()
        .ok_or_else(|| CiError::SchemaValidation("atcp schema missing example[0]".to_owned()))?;

    validate_instance_against_schema(&schema, &base_example)?;

    let mut bad_extra = base_example.clone();
    if let Some(obj) = bad_extra.as_object_mut() {
        obj.insert("extraUnknownField".to_owned(), json!("x"));
    }
    assert_rejected(&schema, &bad_extra, "atcp_additional_properties")?;

    let mut bad_exec = base_example;
    if let Some(limits) = bad_exec
        .get_mut("parserLimits")
        .and_then(Value::as_object_mut)
    {
        limits.insert("executableCodeForbiddenP9".to_owned(), Value::Bool(false));
    }
    assert_rejected(&schema, &bad_exec, "atcp_p9_executable_code_must_be_true")?;
    Ok(())
}

fn verify_ui_schema_negative_probes(path: &Path) -> Result<(), CiError> {
    let schema = load_schema(path)?;
    let base_example = schema
        .get("examples")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .cloned()
        .ok_or_else(|| CiError::SchemaValidation("ui-schema-v2 missing example[0]".to_owned()))?;
    validate_instance_against_schema(&schema, &base_example)?;

    let mut bad_extra = base_example;
    if let Some(obj) = bad_extra.as_object_mut() {
        obj.insert("illegalField".to_owned(), json!(1));
    }
    assert_rejected(&schema, &bad_extra, "ui_schema_v2_additional_properties")?;
    Ok(())
}

fn verify_entitlement_negative_probes(path: &Path) -> Result<(), CiError> {
    let schema = load_schema(path)?;
    let base_example = schema
        .get("examples")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .cloned()
        .ok_or_else(|| {
            CiError::SchemaValidation("entitlement schema missing example[0]".to_owned())
        })?;
    validate_instance_against_schema(&schema, &base_example)?;

    let mut bad_extra = base_example;
    if let Some(obj) = bad_extra.as_object_mut() {
        obj.insert("illegalEnvelopeExtension".to_owned(), json!(1));
    }
    assert_rejected(&schema, &bad_extra, "entitlement_additional_properties")?;
    Ok(())
}
