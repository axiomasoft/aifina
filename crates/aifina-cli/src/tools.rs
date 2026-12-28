use super::*;
use aifina_core::{CurrencyCode, Money, jcs_sha256_hex};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

macro_rules! schema {
    ($f:literal) => {
        include_str!(concat!("../resources/schemas/", $f, ".schema.json"))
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
            let needle = field("query")?;
            let limit = a["limit"].as_u64().unwrap_or(10) as usize;
            let release = a
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or(docs_resource::DEFAULT_SDK_RELEASE);
            let language = a
                .get("language")
                .and_then(Value::as_str)
                .unwrap_or(docs_resource::DEFAULT_LANGUAGE);
            let root = docs_resource::resolve_docs_root();
            docs_resource::search_docs(&root, needle, limit, release, language)
        }
        "aifina_get_schema" => schema(field("schemaName")?),
        "aifina_inspect_sdk" => inspect_sdk(a),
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

const SUPPORTED_SDK_VERSION: &str = "v1";
const VERSION_HINT: &str =
    "Return to SDK version selection and choose supported version v1, A2, or rollback A1.";

fn sdk_problem(code: &'static str, status: u16, detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.into())
        .with_status(status)
        .with_hint(VERSION_HINT)
}

fn is_order_target(target: &str) -> bool {
    matches!(
        target,
        "order" | "ent.order" | "ent.order.save" | "ent_sales_order" | "doc.order"
    )
}

fn inspect_sdk(a: &Value) -> Result<Value> {
    let target = a["target"].as_str().ok_or_else(|| invalid("target"))?;
    let version = a
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or(SUPPORTED_SDK_VERSION);
    let docs_release = match version {
        SUPPORTED_SDK_VERSION => None,
        docs_resource::DEFAULT_SDK_RELEASE => Some(docs_resource::DEFAULT_SDK_RELEASE),
        docs_resource::LEGACY_SDK_RELEASE => Some(docs_resource::LEGACY_SDK_RELEASE),
        _ => {
            return Err(sdk_problem(
                "aifina.sdk.unsupported_version",
                422,
                format!("Unsupported SDK version: {version}"),
            ));
        }
    };
    let language = a
        .get("language")
        .and_then(Value::as_str)
        .unwrap_or(docs_resource::DEFAULT_LANGUAGE);
    let role = a.get("role").and_then(Value::as_str).unwrap_or("author");
    let can_read = a.get("canRead").and_then(Value::as_bool).unwrap_or(true) && role != "denied";
    if !can_read {
        return Err(sdk_problem(
            "aifina.auth.permission_denied",
            403,
            format!("Role '{role}' cannot read SDK metadata for '{target}'"),
        ));
    }
    let can_edit = a
        .get("canEdit")
        .and_then(Value::as_bool)
        .unwrap_or(!matches!(role, "readonly" | "viewer"));

    let api = schema("openapi-v1")?;
    let paths_map = api["paths"]
        .as_object()
        .ok_or_else(|| invalid("missing SDK paths"))?;
    let paths: Vec<&str> = paths_map
        .keys()
        .filter(|p| target == "sdk" || p.contains(target))
        .map(String::as_str)
        .collect();
    let order = is_order_target(target);
    if !order && target != "sdk" && paths.is_empty() {
        return Err(sdk_problem(
            "aifina.sdk.description_not_found",
            404,
            format!("No SDK description found for target '{target}' in version '{version}'"),
        ));
    }

    let mut out = json!({
        "target": target,
        "version": version,
        "supportedVersions": if docs_release.is_some() {
            json!([SUPPORTED_SDK_VERSION, docs_resource::DEFAULT_SDK_RELEASE, docs_resource::LEGACY_SDK_RELEASE])
        } else {
            json!([SUPPORTED_SDK_VERSION])
        },
        "paths": paths,
    });
    if order {
        let root = docs_resource::resolve_docs_root();
        let release = docs_release.unwrap_or(docs_resource::DEFAULT_SDK_RELEASE);
        let docs_ref = docs_resource::order_docs_ref(&root, release, language)?;
        out["docsRef"] = docs_ref;
        out["entry"] = json!({
            "entity": "ent_sales_order",
            "action": "add_field",
            "readOnly": !can_edit,
            "fallbackSlot": aifina_studio::ui_plugin_l1::FALLBACK_EXTRA_ATTRIBUTES_SLOT,
        });
    } else if let Some(release) = docs_release {
        let root = docs_resource::resolve_docs_root();
        let meta = docs_resource::load_meta(&root)?;
        out["docsSnapshot"] = json!({
            "snapshotId": meta.docs.snapshot_id,
            "sdkRelease": release,
            "activeRelease": meta.docs.sdk_release,
            "previousRelease": meta.docs.previous_release,
            "bundleSourceRev": docs_resource::DOCS_BUNDLE_SOURCE_REV,
        });
    }

    let include_slots = a
        .get("includeSlots")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let include_commands = a
        .get("includeCommands")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if include_slots {
        if order {
            out["slots"] = json!([{
                "slot": aifina_studio::ui_plugin_l1::FALLBACK_EXTRA_ATTRIBUTES_SLOT,
                "kind": "fallback",
                "component": "AfField",
                "targetEntity": "ent_sales_order",
                "forbiddenForThirdParty": [aifina_studio::ui_plugin_l1::FORBIDDEN_THIRD_PARTY_SLOT],
            }]);
        } else {
            out["slots"] = json!([]);
            out["slotsReason"] = json!("No placement slots registered for this target.");
        }
    }

    if include_commands {
        if order {
            if can_edit {
                out["commands"] = json!([{
                    "command": "ent.order.save",
                    "ability": "doc.primary.draft",
                    "operation": "add_field",
                    "available": true,
                }]);
            } else {
                out["commands"] = json!([]);
                out["commandsReason"] = json!(
                    "Role lacks doc.primary.draft permission; mutating commands are withheld."
                );
            }
        } else {
            out["commands"] = json!([]);
            out["commandsReason"] = json!("No mutating commands registered for this target.");
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn inspect_sdk_preserves_legacy_reader_shape() {
        let out = invoke("aifina_inspect_sdk", &json!({"target": "sdk"}))
            .await
            .expect("legacy sdk lookup");
        assert_eq!(out["target"], "sdk");
        assert_eq!(out["version"], "v1");
        assert!(out["paths"].as_array().is_some_and(|p| !p.is_empty()));
        assert!(out.get("slots").is_none());
        assert!(out.get("commands").is_none());
    }

    #[tokio::test]
    async fn inspect_sdk_splits_slots_and_commands_matrix() {
        for (inc_slots, inc_cmds) in [(false, false), (true, false), (false, true), (true, true)] {
            let out = invoke(
                "aifina_inspect_sdk",
                &json!({
                    "target": "order",
                    "version": "v1",
                    "includeSlots": inc_slots,
                    "includeCommands": inc_cmds,
                }),
            )
            .await
            .expect("order inspect");
            assert_eq!(out["target"], "order");
            assert_eq!(out["entry"]["entity"], "ent_sales_order");
            assert_eq!(out["entry"]["action"], "add_field");
            assert_eq!(out.get("slots").is_some(), inc_slots);
            assert_eq!(out.get("commands").is_some(), inc_cmds);
            if inc_slots {
                assert_eq!(out["slots"][0]["slot"], "doc.common.extra_attributes");
            }
            if inc_cmds {
                assert_eq!(out["commands"][0]["command"], "ent.order.save");
                assert_eq!(out["commands"][0]["available"], true);
            }
        }
    }

    #[tokio::test]
    async fn inspect_sdk_withholds_commands_for_readonly_role() {
        for (inc_slots, inc_cmds) in [(false, false), (true, false), (false, true), (true, true)] {
            let out = invoke(
                "aifina_inspect_sdk",
                &json!({
                    "target": "order",
                    "version": "v1",
                    "role": "readonly",
                    "includeSlots": inc_slots,
                    "includeCommands": inc_cmds,
                }),
            )
            .await
            .expect("readonly order inspect");
            // Base record stays visible by read right.
            assert_eq!(out["entry"]["entity"], "ent_sales_order");
            assert_eq!(out["entry"]["readOnly"], true);
            assert_eq!(out.get("slots").is_some(), inc_slots);
            assert_eq!(out.get("commands").is_some(), inc_cmds);
            if inc_cmds {
                assert_eq!(out["commands"], json!([]));
                assert!(
                    out["commandsReason"]
                        .as_str()
                        .is_some_and(|s| s.contains("doc.primary.draft"))
                );
            }
        }
    }

    #[tokio::test]
    async fn inspect_sdk_explains_empty_groups_for_path_only_target() {
        let out = invoke(
            "aifina_inspect_sdk",
            &json!({
                "target": "bank",
                "includeSlots": true,
                "includeCommands": true,
            }),
        )
        .await
        .expect("bank paths inspect");
        assert!(out["paths"].as_array().is_some_and(|p| !p.is_empty()));
        assert_eq!(out["slots"], json!([]));
        assert!(out["slotsReason"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(out["commands"], json!([]));
        assert!(
            out["commandsReason"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );
    }

    #[tokio::test]
    async fn inspect_sdk_separates_failure_modes_and_recovers() {
        let bad_ver = invoke(
            "aifina_inspect_sdk",
            &json!({"target": "order", "version": "v99"}),
        )
        .await
        .unwrap_err();
        assert_eq!(bad_ver.code, "aifina.sdk.unsupported_version");
        assert_eq!(bad_ver.status, 422);
        assert!(bad_ver.hint.as_deref().is_some_and(|h| h.contains("v1")));

        let missing = invoke(
            "aifina_inspect_sdk",
            &json!({"target": "unknown.missing.entity", "version": "v1"}),
        )
        .await
        .unwrap_err();
        assert_eq!(missing.code, "aifina.sdk.description_not_found");
        assert_eq!(missing.status, 404);
        assert!(
            missing
                .hint
                .as_deref()
                .is_some_and(|h| h.contains("version"))
        );

        let denied = invoke(
            "aifina_inspect_sdk",
            &json!({"target": "order", "version": "v1", "role": "denied"}),
        )
        .await
        .unwrap_err();
        assert_eq!(denied.code, "aifina.auth.permission_denied");
        assert_eq!(denied.status, 403);
        assert!(
            denied
                .hint
                .as_deref()
                .is_some_and(|h| h.contains("version"))
        );

        // Repeat with valid version, known target and allowed role succeeds.
        let ok = invoke(
            "aifina_inspect_sdk",
            &json!({"target": "order", "version": "v1", "includeSlots": false, "includeCommands": true}),
        )
        .await
        .expect("recovered inspect");
        assert!(ok.get("slots").is_none());
        assert_eq!(ok["commands"][0]["command"], "ent.order.save");
    }
}
