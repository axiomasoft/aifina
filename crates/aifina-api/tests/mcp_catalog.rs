//! Check the live S03.04 contract and track differences from the example v1 schema.
use aifina_api::mcp::catalog::{CatalogError, ToolCatalog, ToolId, wire_name};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[test]
fn descriptors_match_contract() {
    let schema: Value = serde_json::from_str(include_str!(
        "../../../plan/examples/schemas/mcp-tool-descriptor.v1.schema.json"
    ))
    .unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let contract = include_str!(
        "../../../plan/specs/contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md"
    );
    let catalog = ToolCatalog::canonical().unwrap();
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    for row in contract.lines().filter(|s| s.starts_with("| `")) {
        let fields: Vec<_> = row
            .split('|')
            .skip(1)
            .map(|s| s.trim().trim_matches('`'))
            .collect();
        if !fields.get(1).is_some_and(|s| s.starts_with("aifina.")) {
            continue;
        }
        let name = fields[1].replace('.', "_");
        let tool = catalog.get(&name).unwrap();
        let d = serde_json::to_value(tool.descriptor().unwrap()).unwrap();
        assert!(ids.insert(tool.id));
        assert!(names.insert(name.to_owned()));
        assert_eq!(d["name"], name);
        assert_eq!(d["x-provenance"], "S03.04");
        let m = &d["_meta"];
        assert_eq!(m["id"], fields[0]);
        assert_eq!(m["tier"].to_string(), fields[2]);
        assert_eq!(m["ai_forbidden"], fields[3] == "true");
        let (effect, confirm) = match fields[2] {
            "0" => ("read", "none"),
            "1" => ("draft", "none"),
            "2" | "3" => ("write", "confirm"),
            _ => panic!("invalid tier"),
        };
        let mut action =
            json!({"sideEffect":effect,"confirmation":confirm,"idempotentCommit":true});
        let settlement = tool.id == ToolId::Federation(1);
        if settlement {
            action["side_effect"] = json!(effect);
            action["idempotent_commit"] = json!(true);
            let schema: Value = serde_json::from_str(include_str!(
                "../../../contracts/schemas/f01-deal-settlement.v1.schema.json"
            ))
            .unwrap();
            assert_eq!(d["outputSchema"], schema);
        }
        assert_eq!(m["dev.agentools/action"], action);
        let hints = json!({"readOnlyHint":fields.contains(&"read_only"),"destructiveHint":false,"idempotentHint":true,"openWorldHint":false});
        assert_eq!(d["annotations"], hints);
        assert_eq!(m["annotations"], hints);
        assert_eq!(d["inputSchema"]["additionalProperties"], false);
        assert_eq!(d.as_object().unwrap().len(), 6 + usize::from(settlement));
        assert_eq!(m.as_object().unwrap().len(), 7);
        assert_eq!(d["inputSchema"].as_object().unwrap().len(), 4);
        assert_eq!(d["inputSchema"]["type"], "object");
        let description = if fields[0] == "099" {
            // Live wording keeps connector names outside the core.
            "Загрузка табеля Т-13 (вручную или из внешнего коннектора учёта времени)".to_owned()
        } else {
            row.rsplit('|').nth(1).unwrap().trim().replace("**", "")
        };
        assert_eq!(d["description"], description, "{name}");
        let input = &d["inputSchema"];
        let arguments = jsonschema::validator_for(input).unwrap();
        assert!(!arguments.is_valid(&json!({"unexpected_field":"value"})));
        for (name, property) in input["properties"].as_object().unwrap() {
            let origin = match name.as_str() {
                "entry_id" | "doc_id" | "party_id" | "blob_ref" | "connector_id"
                | "transaction_id" | "asset_id" | "lot_id" | "employee_id" | "vaulter_blob_ref" => {
                    "server_resolved"
                }
                "amount"
                | "expected_gross_minor"
                | "expected_vat_minor"
                | "expected_revision"
                | "accounting_date"
                | "economic_date"
                | "knowledge_date"
                | "as_of_date"
                | "limit" => "optimistic_assertion",
                "domain" | "cost_account" | "vat_rate_code" | "book_code" => "enum_closed",
                "cursor" | "account_code" | "period" | "scenario" | "postings" | "marking_code"
                | "query" | "dealUuid" | "metric_ids" => "llm_free",
                _ => panic!("missing provenance expectation for {name}"),
            };
            assert_eq!(property["x-provenance"], origin, "{name}");
        }
        check_example_schema(&validator, fields[0], &d);
    }
    assert_eq!(ids.len(), 134);
    assert_eq!(names.len(), 134);
    assert_eq!(
        ids.iter()
            .filter(|id| matches!(id, ToolId::Business(_)))
            .count(),
        128
    );
    assert_eq!(catalog.iter().count(), 134);
}

// The example describes an alternate envelope. Compare the unmodified descriptor
// with the unmodified schema and account for each difference by ID and field.
// In particular, changing the six pinned sibling descriptors would break their ABI.
fn check_example_schema(validator: &jsonschema::Validator, id: &str, descriptor: &Value) {
    use jsonschema::error::ValidationErrorKind as Kind;
    let mut expected = vec![
        if id == "F01" {
            "+outputSchema,x-provenance"
        } else {
            "+x-provenance"
        },
        "/_meta+ability,ai_forbidden,annotations,id,tier",
        "/_meta-com.axioma/security",
        "/annotations-title",
        "/description:pattern",
        "/inputSchema-$schema",
    ];
    match id {
        "018" => expected.push("/inputSchema/properties/connector_id/format:enum"),
        "111" => expected.push("/description:minLength"),
        "113" => expected.push("/inputSchema/properties:minProperties"),
        "123" => expected.extend([
            "/inputSchema/properties/scenario+oneOf",
            "/inputSchema/properties/scenario-type",
        ]),
        "F01" | "F04" | "F05" | "F06" => expected.extend([
            "/inputSchema/properties+dealUuid",
            "/inputSchema/properties:propertyName",
        ]),
        _ => {}
    }
    if id == "F01" {
        expected.push("/_meta/dev.agentools~1action+idempotent_commit,side_effect");
    }
    let mut actual = Vec::new();
    for error in validator.iter_errors(descriptor) {
        let path = &error.instance_path;
        let difference = match &error.kind {
            Kind::AdditionalProperties { unexpected } => {
                let mut keys = unexpected.iter().map(String::as_str).collect::<Vec<_>>();
                keys.sort_unstable();
                format!("{path}+{}", keys.join(","))
            }
            Kind::Required {
                property: Value::String(name),
            } => format!("{path}-{name}"),
            Kind::Pattern { .. } => format!("{path}:pattern"),
            Kind::Enum { .. } => format!("{path}:enum"),
            Kind::MinLength { limit: 40 } => format!("{path}:minLength"),
            Kind::MinProperties { limit: 1 } => format!("{path}:minProperties"),
            Kind::PropertyNames { error } if error.instance.as_ref() == "dealUuid" => {
                format!("{path}:propertyName")
            }
            _ => format!("{path}: unexpected {error}"),
        };
        actual.push(difference);
    }
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected, "{id}");
}

#[test]
fn posting_amounts_are_decimal_strings() {
    let tool = ToolCatalog::canonical()
        .unwrap()
        .get("aifina_edo_post_primary_doc")
        .unwrap();
    let d = serde_json::to_value(tool.descriptor().unwrap()).unwrap();
    let props = &d["inputSchema"]["properties"];
    for (field, source) in [
        ("doc_id", "server_resolved"),
        ("vaulter_blob_ref", "server_resolved"),
        ("cost_account", "enum_closed"),
        ("vat_rate_code", "enum_closed"),
        ("accounting_date", "optimistic_assertion"),
        ("expected_revision", "optimistic_assertion"),
        ("expected_gross_minor", "optimistic_assertion"),
        ("expected_vat_minor", "optimistic_assertion"),
    ] {
        assert_eq!(props[field]["x-provenance"], source);
    }
    let mut args = json!({"doc_id":"doc_01J00000000000000000000001","accounting_date":"2026-04-19","cost_account":"26","vat_rate_code":"VAT_0","expected_revision":1,"expected_gross_minor":"1250050","expected_vat_minor":"0"});
    tool.validate_arguments(&args).unwrap();
    for (field, valid) in [
        ("expected_gross_minor", "1250050"),
        ("expected_vat_minor", "0"),
    ] {
        assert_eq!(props[field]["type"], "string");
        for bad in [
            json!(123),
            json!("01"),
            json!("9223372036854775808"),
            json!("-1"),
        ] {
            args[field] = bad;
            assert_eq!(
                tool.validate_arguments(&args).unwrap_err().code,
                "aifina.validation.invalid_payload"
            );
        }
        args[field] = json!(valid);
    }
    args["extra"] = json!(true);
    assert_eq!(
        tool.validate_arguments(&args).unwrap_err().code,
        "aifina.validation.invalid_payload"
    );
}

#[test]
fn admission_rejects_ambiguous_names_and_duplicate_ordinals() {
    let catalog = ToolCatalog::canonical().unwrap();
    let mut cases = 0;
    let mut replace = |name: &str, id| {
        cases += 1;
        ToolCatalog::new(catalog.iter().map(|(_, t)| {
            let mut def = t.to_owned();
            if t.id == ToolId::Business(2) {
                def.logical_name = name;
                def.id = id;
            }
            def
        }))
        .map(|_| ())
    };
    let id = ToolId::Business(2);
    assert!(matches!(
        replace("aifina.gl.get_account_card", ToolId::Business(1)),
        Err(CatalogError::InvalidIds)
    ));
    for name in [
        "aifina.gl.list_accounts",
        "aifina.gl.list.accounts",
        "aifina.gl_list.accounts",
    ] {
        assert!(
            matches!(replace(name,id),Err(CatalogError::DuplicateName(n)) if n=="aifina_gl_list_accounts")
        );
    }
    for name in [
        "plugin__get",
        "plugin.a__b",
        "plugin..get",
        ".get",
        "plugin.",
        "plugin._get",
        "plugin.get_",
        "_plugin.get",
        "plugin_.get",
        "",
    ] {
        assert!(matches!(replace(name,id),Err(CatalogError::InvalidName(n)) if n==name));
    }
    assert_eq!(wire_name("plugin.a_b.c").unwrap(), "plugin__a_b__c");
    assert_eq!(wire_name("plugin.a.b_c").unwrap(), "plugin__a__b_c");
    for prefix in ["plugin.", "aifina."] {
        let mut name = format!(
            "{prefix}{}",
            "x".repeat(if prefix == "plugin." { 56 } else { 57 })
        );
        assert_eq!(wire_name(&name).unwrap().len(), 64);
        replace(&name, id).unwrap();
        name.push('x');
        assert!(matches!(replace(&name,id),Err(CatalogError::InvalidName(n)) if n==name));
    }
    assert_eq!(cases, 18);
}
