use super::*;
use crate::{
    ApiState,
    mcp::{McpJsonRpcRequest, dispatch_scoped_mcp},
};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, SessionId, TenantCtx};
use http_body_util::BodyExt;

#[tokio::test]
async fn mcp_catalog_and_annotations_invariants() {
    let catalog = ToolCatalog::canonical().unwrap();
    assert_eq!(catalog.iter().count(), 134);
    let contract = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plan/specs/contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md"
    ));
    // Compare every stable ID, name, tier and effect against the independent contract.
    let mut matched = std::collections::BTreeSet::new();
    for row in contract.lines().filter(|s| s.starts_with("| `")) {
        let fields: Vec<_> = row
            .split('|')
            .skip(1)
            .map(|s| s.trim().trim_matches('`'))
            .collect();
        if !fields.get(1).is_some_and(|s| s.starts_with("aifina.")) {
            continue;
        }
        let wire = fields[1].replace('.', "_");
        let tool = catalog.get(&wire).unwrap();
        assert!(matched.insert(tool.id));
        assert_eq!(tool.id.label(), fields[0]);
        assert_eq!(tool.tier.to_string(), fields[2]);
        assert_eq!(tool.ai_forbidden(), fields[3] == "true");
        let desc = serde_json::to_value(tool.descriptor().unwrap()).unwrap();
        assert_eq!(desc["name"], wire);
        assert!(wire.len() <= 64);
        assert_eq!(desc["annotations"], desc["_meta"]["annotations"]);
        assert_eq!(
            desc["annotations"]["readOnlyHint"],
            fields.contains(&"read_only")
        );
        assert_eq!(desc["inputSchema"]["additionalProperties"], false);
        assert_eq!(desc["x-provenance"], tool.provenance);
        let mut unsigned = desc.clone();
        let pin = unsigned["_meta"]
            .as_object_mut()
            .unwrap()
            .remove("com.axioma/schemaPin")
            .unwrap();
        assert_eq!(
            pin,
            format!("sha256:{}", aifina_core::jcs_sha256_hex(&unsigned).unwrap())
        );
    }
    assert_eq!(matched.len(), 134);
    let mut declarations: Vec<_> = catalog.iter().map(|(_, t)| t.clone()).collect();
    declarations[1].logical_name = declarations[0].logical_name;
    assert!(matches!(
        ToolCatalog::new(declarations),
        Err(CatalogError::DuplicateName(_))
    ));
    assert!(matches!(
        ToolCatalog::new(domain_128_tools::TOOLS),
        Err(CatalogError::InvalidIds)
    ));
    let payment = catalog.get("aifina_bank_create_payment_request").unwrap();
    assert!(
        payment
            .validate_arguments(&json!({"amount":{"minor":"10","currency":"RUB"}}))
            .is_ok()
    );
    assert!(
        payment
            .validate_arguments(&json!({"amount":{"minor":10,"currency":"RUB"}}))
            .is_err()
    );
    let post = catalog.get("aifina_edo_post_primary_doc").unwrap();
    let mut doc = json!({"doc_id":aifina_core::DocumentId::generate(),"accounting_date":"2026-04-19",
        "expected_gross_minor":"12200","expected_vat_minor":"2200","cost_account":"44.01","vat_rate_code":"VAT_22","expected_revision":1});
    post.validate_arguments(&doc).unwrap();
    doc["doc_id"] = json!("doc_bad");
    assert!(post.validate_arguments(&doc).is_err());

    let state = ApiState::new(Default::default(), Default::default());
    let role = PersonaId::Owner;
    let ctx = TenantCtx {
        org_id: state.default_org_id.clone(),
        tenant_id: state.default_tenant_id.clone(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: role.as_str().into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "catalog-owner".into(),
                org_id: ctx.org_id.clone(),
                user_id: ctx.actor_id.to_string(),
                role_id: role.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "MCP catalog test".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .unwrap();
    let rpc = async |method: &str, params: Value, sibling| {
        let req = McpJsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(1)),
            method: method.into(),
            params,
        };
        let response = dispatch_scoped_mcp(&state, &ctx, req, 1, sibling).await;
        let status = response.status().as_u16();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice::<Value>(&bytes).unwrap())
    };
    let snapshot = state.authz.compile_snapshot_for_ctx(&ctx, 1).unwrap();
    // Give all six facades their abilities, including the two out-of-scope tools.
    let mut full = snapshot.to_owned();
    full.effective_mask = aifina_authz::AbilityBitMask::from_keys(&[
        "treasury.calendar.read",
        "doc.primary.read",
        "org.party.read",
        "inventory.movement.post",
        "doc.primary.draft",
    ]);
    let page = crate::mcp::disclosure::list_live_tools(catalog, &[], &json!({}), &ctx, &full, true)
        .unwrap();
    let ids: Vec<_> = page["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["_meta"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["F03", "F01", "F02", "F06"]);
    for sibling in [false, true] {
        let (status, page) = rpc("tools/list", json!({}), sibling).await;
        assert_eq!(status, 200, "{page}");
        let tools = page["result"]["tools"].as_array().unwrap();
        let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(names.windows(2).all(|p| p[0] < p[1]));
        for desc in tools {
            assert_eq!(desc["_meta"]["ai_forbidden"], false);
            assert!(snapshot.has_effective_ability(desc["_meta"]["ability"].as_str().unwrap()));
            assert_eq!(
                desc["name"]
                    .as_str()
                    .unwrap()
                    .starts_with("aifina_federation_"),
                sibling
            );
        }
        if sibling {
            let expected: Vec<_> = catalog
                .iter()
                .filter(|(_, t)| {
                    matches!(t.id, ToolId::Federation(1..=3 | 6))
                        && snapshot.has_effective_ability(t.ability)
                })
                .map(|(n, _)| n)
                .collect();
            assert!(!expected.is_empty());
            assert_eq!(names, expected);
        } else {
            assert!((8..=15).contains(&tools.len()));
            for (wire, _) in catalog.iter().filter(|(_, t)| t.id.is_anchor()) {
                assert!(names.contains(&wire));
            }
        }
    }
    for (wire, _) in catalog.iter().filter(|(_, t)| t.ai_forbidden()) {
        let (status, body) = rpc("tools/call", json!({"name":wire,"arguments":{}}), false).await;
        assert_eq!(status, 403);
        assert_eq!(body["code"], "aifina.auth.ai_execution_forbidden");
    }
    for (args, code) in [
        (json!({"typo":1}), "aifina.validation.invalid_payload"),
        (
            json!({"nested":[{"org_id":"bad"}]}),
            "aifina.validation.boundary_arg_forbidden",
        ),
    ] {
        let (_, body) = rpc(
            "tools/call",
            json!({"name":"aifina_skd_close_semantic_query_describe","arguments":args}),
            false,
        )
        .await;
        assert_eq!(body["code"], code);
    }
    let (status, _) = rpc(
        "tools/call",
        json!({"name":"aifina.query","arguments":{}}),
        true,
    )
    .await;
    assert_eq!(status, 403);
}

#[test]
fn canonical_descriptors_and_pins_are_stable_across_listings() {
    let catalog = ToolCatalog::canonical().unwrap();
    let mut count = 0;
    for (name, entry) in catalog.entries() {
        let wire = entry.descriptor().unwrap();
        assert_eq!(wire["name"], name);
        assert_eq!(wire, &entry.definition.wire_descriptor().unwrap());
        assert!(std::ptr::eq(wire, entry.descriptor().unwrap()));
        count += 1;
    }
    assert_eq!(count, 134);
}
