//! Permission, continuation and argument checks on the stateless MCP surface.
use aifina_api::{
    ApiState,
    mcp::{
        McpJsonRpcRequest,
        catalog::{ToolCatalog, ToolId},
        dispatch_stateless_mcp,
    },
};
use aifina_authz::{AbilityBitMask, PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, SessionId, TenantCtx};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[path = "mcp_discovery/context.rs"]
mod context;
#[path = "mcp_discovery/cursor.rs"]
mod cursor;

fn owner() -> Result<(ApiState, TenantCtx), aifina_core::ProblemDetails> {
    let state = ApiState::new(Default::default(), Default::default());
    let role = PersonaId::Owner;
    let ctx = TenantCtx {
        org_id: state.default_org_id.to_owned(),
        tenant_id: state.default_tenant_id.to_owned(),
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
    state.authz.grant_role(
        UserRoleAssignment {
            id: "catalog-owner".into(),
            org_id: ctx.org_id.to_owned(),
            user_id: ctx.actor_id.to_string(),
            role_id: role.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "MCP discovery".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    Ok((state, ctx))
}

#[rustfmt::skip]
const INTENTS:[(&str,u8);50]=[
    ("gl list accounts",1),("gl get account card",2),("gl list journal entries",3),
    ("gl get journal entry",4),("gl stage manual memo",5),("gl post manual memo",6),
    ("gl reverse entry red storno",7),("gl preview settlement alloc",8),
    ("gl preview fx revaluation",10),("gl post fx revaluation",11),
    ("bank list accounts balances",17),("bank sync statement connector",18),
    ("bank import statement blob",19),("bank list unmatched tx",20),
    ("bank stage tx categorization",21),("bank post tx categorization",22),
    ("bank reconcile acquiring 5703",23),("bank create payment request",25),
    ("bank get payment calendar",27),("bank forecast cash gaps",28),
    ("edo list primary docs",33),("edo get primary doc",34),
    ("edo stage primary draft",35),("edo post primary doc",36),
    ("edo void primary draft",37),("edo stage ocr from vault",38),
    ("edo list inbox",40),("edo render typst print",44),
    ("tax get tax calendar",49),("tax calculate vat period",50),
    ("tax inspect vat books",51),("tax calculate profit pbu18",53),
    ("fa list assets",65),("fa get asset revisions",66),
    ("fa commission fixed asset",68),("fa preview depreciation",71),
    ("inv get stock balances",81),("inv trace lot lineage",82),
    ("inv reserve stock soft",83),("inv post warehouse transfer",85),
    ("payroll list employments",97),("payroll stage hiring order",98),
    ("payroll import timesheet t13",99),("payroll calc monthly payroll",101),
    ("payroll calc vacation pp922",102),("payroll audit pii retention",112),
    ("run month checks 36",117),("preview month close osv",118),
    ("execute hard close",120),("export osv xlsx",125),
];

#[test]
fn disclosure_tracks_intent_and_never_pads_sparse_grants() {
    let (state, ctx) = owner().unwrap();
    let mut snap = state.authz.compile_snapshot_for_ctx(&ctx, 1).unwrap();
    let catalog = ToolCatalog::canonical().unwrap();
    snap.effective_mask =
        AbilityBitMask::from_keys(&catalog.iter().map(|(_, t)| t.ability).collect::<Vec<_>>());
    let mut seen = BTreeSet::new();
    for (intent, wanted) in INTENTS {
        assert!(seen.insert(intent));
        let tools = catalog.disclose(&snap, intent, 15);
        assert_eq!(tools.len(), 15);
        let mut ids = BTreeSet::new();
        let mut names = Vec::new();
        for t in tools {
            let ToolId::Business(id) = t.id else {
                panic!("facade in business list")
            };
            assert!(!matches!(id, 29..=32 | 60 | 122));
            assert!(ids.insert(id));
            names.push(t.logical_name.replace('.', "_"));
        }
        assert!(
            names
                .windows(2)
                .all(|p| p[0].encode_utf16().lt(p[1].encode_utf16()))
        );
        for id in [113, 114, 115, 116, wanted] {
            assert!(ids.contains(&id), "{intent}: missing {id} in {ids:?}");
        }
    }
    assert_eq!(seen.len(), 50);
    for (limit, expected) in [(0, 8), (12, 12), (100, 15)] {
        let tools = catalog.disclose(&snap, "ledger", limit);
        assert_eq!(tools.len(), expected);
        for id in 113..=116 {
            assert!(tools.iter().any(|t| t.id == ToolId::Business(id)));
        }
    }
    snap.effective_mask = AbilityBitMask::from_keys(&["ledger.coa.read", "ai.copilot.query"]);
    assert_eq!(
        catalog
            .disclose(&snap, "payroll", 15)
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        [
            ToolId::Business(1),
            ToolId::Business(116),
            ToolId::Business(113)
        ]
    );
    snap.effective_mask = AbilityBitMask::EMPTY;
    assert!(catalog.disclose(&snap, "ledger", 8).is_empty());
}

#[tokio::test]
async fn explicit_requests_for_human_only_actions_do_not_disclose_them() {
    let (state, ctx) = owner().unwrap();
    for query in [
        "push payment draft",
        "execute payment direct",
        "push payroll registry",
        "settle payment confirm",
        "submit tks signed",
        "seal bfo period",
    ] {
        let request = McpJsonRpcRequest {
            jsonrpc: "2.0".into(),
            method: "tools/list".into(),
            id: Some(json!(1)),
            params: json!({"query":query}),
        };
        let response = dispatch_stateless_mcp(&state, &ctx, request, 1).await;
        assert_eq!(response.status().as_u16(), 200);
        let bytes = axum::body::to_bytes(response.into_body(), 786_500)
            .await
            .unwrap();
        let reply: Value = serde_json::from_slice(&bytes).unwrap();
        let tools = reply["result"]["tools"].as_array().unwrap();
        assert!((8..=15).contains(&tools.len()));
        let mut ids = BTreeSet::new();
        for tool in tools {
            assert_eq!(tool["_meta"]["ai_forbidden"], false);
            if let Some(id) = tool["_meta"]["id"].as_str() {
                assert!(!matches!(id, "029" | "030" | "031" | "032" | "060" | "122"));
                assert!(!id.starts_with('F'));
                assert!(ids.insert(id));
            }
        }
        for id in ["113", "114", "115", "116"] {
            assert!(ids.contains(id));
        }
    }
}
