use super::*;
use aifina_core::{CurrencyCode, Money, jcs_sha256_hex};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

const DOCS: &str = include_str!("../../../docs/llms-full.txt");
macro_rules! schema {
    ($f:literal) => {
        include_str!(concat!(
            "../../../plan/examples/schemas/",
            $f,
            ".schema.json"
        ))
    };
}
pub(super) fn schema(name: &str) -> Result<Value> {
    parse(match name {
        "ui-schema-v2" => schema!("ui-schema-v2"),
        "atcp-v2-manifest" => schema!("atcp-v2-manifest"),
        "atcp-v2-xsd-mapping" => schema!("atcp-v2-xsd-mapping"),
        "axioma-ir-v2" => schema!("axioma-ir-v2"),
        "af-app-bridge-sep1865" => schema!("af-app-bridge-sep1865"),
        "amendment-proposal-v2" => schema!("amendment-proposal.v2"),
        "openapi-v1" => include_str!("../../../contracts/openapi/aifina-v1.openapi.json"),
        _ => return Err(invalid("unknown schema")),
    })
}
pub(super) fn file(name: &str) -> Result<PathBuf> {
    let p = Path::new(name).canonicalize().map_err(invalid)?;
    if !p.starts_with(std::env::current_dir().map_err(invalid)?)
        || !p.is_file()
        || p.metadata().map_err(invalid)?.len() > 16 * 1024 * 1024
    {
        return Err(invalid("bounded project file required"));
    }
    Ok(p)
}
fn balanced(lines: &Value) -> Result<Value> {
    let mut totals = BTreeMap::<String, i128>::new();
    for line in lines.as_array().ok_or_else(|| invalid("missing lines"))? {
        let m: Money = serde_json::from_value(line["amount"].clone()).map_err(invalid)?;
        let sign = if line["side"] == "DEBIT" { 1 } else { -1 };
        *totals.entry(m.currency.to_string()).or_default() += sign * i128::from(m.minor);
    }
    if totals.values().any(|v| *v != 0) {
        return Err(invalid("debits must equal credits in each currency"));
    }
    Ok(json!({"balanced":true}))
}
pub(super) async fn invoke(name: &str, a: &Value) -> Result<Value> {
    let field = |k: &str| a[k].as_str().ok_or_else(|| invalid(k));
    match name {
        "aifina_introspect_enterprise" | "aifina_simulate_sandbox" | "aifina_preview_artifact" => {
            let path = Path::new(a["projectPath"].as_str().unwrap_or("."))
                .canonicalize()
                .map_err(invalid)?;
            if !path.starts_with(std::env::current_dir().map_err(invalid)?) {
                return Err(invalid(
                    "Expected an add-on inside the MCP project directory",
                ));
            }
            let action = match name {
                "aifina_introspect_enterprise" => "inspect",
                "aifina_preview_artifact" => "preview",
                _ => "check",
            };
            commands::addon::run(action, &path)
        }
        "aifina_search_docs" => {
            let needle = field("query")?.to_lowercase();
            Ok(
                json!({"matches":DOCS.lines().filter(|s|s.to_lowercase().contains(&needle)).take(a["limit"].as_u64().unwrap_or(10) as usize).collect::<Vec<_>>()}),
            )
        }
        "aifina_get_schema" => schema(field("schemaName")?),
        "aifina_inspect_sdk" => {
            let api = schema("openapi-v1")?;
            let target = field("target")?;
            let paths = api["paths"]
                .as_object()
                .ok_or_else(|| invalid("missing SDK paths"))?;
            Ok(
                json!({"target":target,"paths":paths.keys().filter(|p|target=="sdk"||p.contains(target)).collect::<Vec<_>>()}),
            )
        }
        "aifina_plan_extension" => Ok(
            json!({"goal":a["goal"],"level":a["preferredLevel"],"targets":a["targetEntities"],"steps":match field("preferredLevel")?{"L1_STUDIO"=>["aifina add page","aifina check --json"],"L2A_WASM"=>["aifina add hook","aifina test"],"L2B_APP"=>["aifina_get_schema af-app-bridge-sep1865","aifina inspect sdk"],_=>["aifina inspect sdk","aifina test --dual-db"]}}),
        ),
        "aifina_validate_studio_yaml" => {
            let f = aifina_studio::adapters::yaml_loader::load_file(&file(field("yamlPath")?)?)?;
            serde_json::from_slice(&f.jcs).map_err(invalid)
        }
        "aifina_validate_ui_schema" => {
            let doc = parse(field("schemaJson")?)?;
            validate_ui(doc)?;
            Ok(json!({"valid":true}))
        }
        "aifina_validate_wit" => {
            let path = file(field("witPath")?)?;
            wit_parser::Resolve::default()
                .push_file(path)
                .map_err(invalid)?;
            let wasm = file(field("wasmPath")?)?;
            project::validate_module(&fs::read(wasm).map_err(invalid)?)?;
            Ok(json!({"valid":true}))
        }
        "aifina_check_double_entry" => balanced(&a["lines"]),
        "aifina_run_tests" => project::test(false, a["filter"].as_str(), field("scope")?).await,
        "aifina_replay_hook" => project::replay(field("docId")?, &file(field("wasmPath")?)?),
        "aifina_explain_error" => {
            let code = field("problemCode")?;
            let p = ProblemDetails::from_code(code, "SDK diagnostic").with_hint(
                "Inspect the operation, input schema and authorizing session before retrying.",
            );
            serde_json::to_value(p).map_err(invalid)
        }
        "aifina_generate_fixture" => {
            let currency = CurrencyCode::parse(field("currency")?).map_err(invalid)?;
            let seed = a["seed"].as_u64().unwrap_or(0);
            let digest =
                jcs_sha256_hex(&(field("fixtureKind")?, currency, seed)).map_err(invalid)?;
            Ok(
                json!({"fixtureKind":a["fixtureKind"],"seed":seed,"fingerprint":digest,"amount":Money::new(1,currency).map_err(invalid)?}),
            )
        }
        _ => Err(invalid("unknown developer tool")),
    }
}

pub(super) fn validate_ui(doc: Value) -> Result<()> {
    let s = schema("ui-schema-v2")?;
    jsonschema::validator_for(&s)
        .map_err(invalid)?
        .validate(&doc)
        .map_err(invalid)?;
    aifina_studio::domain::catalog_guard::CatalogGuard::from_schema()
        .map_err(|e| invalid(format!("{e:?}")))?
        .validate_renderer_document(&aifina_ports::UiSchemaDocument {
            form_key: "sdk".into(),
            version: 1,
            schema_sha256: jcs_sha256_hex(&doc).map_err(invalid)?,
            schema_json: doc,
        })?;
    Ok(())
}
