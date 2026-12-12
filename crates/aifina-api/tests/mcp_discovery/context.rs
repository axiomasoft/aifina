use super::*;
use aifina_api::mcp::catalog::{ArgumentKind, CatalogError, ToolArgument};
use aifina_core::ProblemDetails;
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use axum::body::to_bytes;
use proptest::test_runner::{Config, RngSeed, TestRunner};
use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const KEYS: &[&str] = &[
    "org_id",
    "subject_id",
    "on_behalf_of",
    "company_id",
    "placement_epoch",
    "policy_epoch",
    "tenantId",
    "actorId",
    "rlsContext",
    "trusted",
    "orgId",
    "subjectId",
    "onBehalfOf",
    "companyId",
    "placementEpoch",
    "policyEpoch",
    "tenant_id",
    "actor_id",
    "rls_context",
    "TrUsTeD",
    "oRg_iD",
    "SUBJECT_ID",
    "data.tenant.code",
    "oldActorId",
    "meta/RLSContext",
    "x-trusted-y",
    "accountId",
    "role_id",
    "activeRoleId",
    "active_role",
    "persona",
    "impersonat",
    "organization_id",
    "caller_surface",
    "callerSurface",
    "nested:policy-epoch",
    "prefixOnBehalfOf",
    "source_subject_key",
    "prefix_cOmPaNy_iD",
    "pOlIcY-ePoCh",
    "x.on_behalf_of",
];
const SAFE: &[&str] = &[
    "cost_account",
    "entrusted",
    "counterparty_inn",
    "contractor",
    "organic",
    "policyholder",
    "subjective",
    "trustee",
    "personality",
    "untrusted",
];
const BOUNDARY: &str = "aifina.validation.boundary_arg_forbidden";
const DENIED: &str = "aifina.auth.permission_denied";

#[test]
fn declarations_and_direct_arguments_share_the_guard() {
    let catalog = ToolCatalog::canonical().unwrap();
    for &name in KEYS.iter().chain(SAFE) {
        let args = [ToolArgument {
            name,
            required: true,
            kind: ArgumentKind::Text,
        }];
        let mut tool = catalog.get("aifina_gl_list_accounts").unwrap().to_owned();
        tool.arguments = &args;
        let check = tool.validate_arguments(&json!({(name):"org_id"}));
        let built = ToolCatalog::new(catalog.iter().map(|(_, t)| {
            let mut def = t.to_owned();
            if t.id == ToolId::Business(1) {
                def.arguments = &args;
            }
            def
        }));
        if SAFE.contains(&name) {
            check.unwrap();
            built.unwrap();
        } else {
            assert_eq!(check.unwrap_err().code, BOUNDARY, "{name}");
            assert!(
                matches!(built,Err(CatalogError::InvalidDescriptor(n)) if n=="aifina_gl_list_accounts"),
                "{name}"
            );
        }
    }
}

#[derive(Default)]
struct Activity(AtomicUsize);
impl CommandBus for Activity {
    fn dispatch<'a>(
        &'a self,
        _: &'a TenantCtx,
        _: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Box::pin(async {
            Err(ProblemDetails::from_code(
                "aifina.internal.unexpected",
                "unexpected command",
            ))
        })
    }
}
impl SemanticQuery for Activity {
    fn execute<'a>(
        &'a self,
        _: &'a TenantCtx,
        _: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Box::pin(async {
            Err(ProblemDetails::from_code(
                "aifina.internal.unexpected",
                "unexpected query",
            ))
        })
    }
}

type Tree = (&'static str, Value, Value);
fn generated_trees() -> Result<Vec<Tree>, String> {
    let mut runner = TestRunner::new(Config {
        cases: 300,
        rng_seed: RngSeed::Fixed(0x1ced),
        failure_persistence: None,
        ..Config::default()
    });
    let trees = RefCell::new(Vec::new());
    runner
        .run(
            &(
                proptest::collection::vec(
                    ("[a-z]{2,9}", proptest::collection::vec(0u16..1000, 0..5)),
                    8,
                ),
                0usize..SAFE.len(),
                0u32..100_000,
            ),
            |(layers, safe, n)| {
                let mut trees = trees.borrow_mut();
                let i = trees.len();
                let key = KEYS[i % KEYS.len()];
                let depth = 1 + i % 8;
                let nest = |field: &str| {
                    let mut v = json!({(field):key,"amount_text":n.to_string()});
                    for (j, (label, noise)) in layers.iter().take(depth - 1).enumerate() {
                        v = if (j + i / 8) % 2 == 0 {
                            json!({"entries":v,"notes":[label,noise]})
                        } else {
                            json!([noise, v, label])
                        };
                    }
                    json!({"payload":v})
                };
                trees.push((key, nest(key), nest(SAFE[safe])));
                Ok(())
            },
        )
        .map_err(|e| e.to_string())?;
    Ok(trees.into_inner())
}

#[tokio::test]
async fn recursive_context_rejection_precedes_schema_and_effects() {
    let (mut state, ctx) = owner().unwrap();
    let activity = Arc::new(Activity::default());
    state.command_bus = activity.clone();
    state.semantic_query = activity.clone();
    let check = async |name: &str, args: Value, status: u16, code: &str| {
        let req = McpJsonRpcRequest {
            jsonrpc: "2.0".into(),
            method: "tools/call".into(),
            id: Some(json!(1)),
            params: json!({"name":name,"arguments":args}),
        };
        let response = dispatch_stateless_mcp(&state, &ctx, req, 1).await;
        assert_eq!(response.status().as_u16(), status, "{args}");
        assert_eq!(
            response.headers()["content-type"],
            "application/problem+json; charset=utf-8"
        );
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(body["status"], status);
        assert_eq!(body["code"], code, "{body} {args}");
    };
    let expected = |key: &str| match key {
        "trusted" | "caller_surface" | "callerSurface" => (403, DENIED),
        _ => (400, BOUNDARY),
    };
    let name = "aifina_skd_close_semantic_query_describe";
    for &key in KEYS {
        let (status, code) = expected(key);
        check(name, json!({(key):false}), status, code).await;
    }
    let tool = ToolCatalog::canonical().unwrap().get(name).unwrap();
    let trees = generated_trees().unwrap();
    assert_eq!(trees.len(), 300);
    let mut seen = BTreeSet::new();
    for (key, bad, good) in trees {
        seen.insert(key);
        assert_eq!(tool.validate_arguments(&bad).unwrap_err().code, BOUNDARY);
        assert_eq!(
            tool.validate_arguments(&good).unwrap_err().code,
            "aifina.validation.invalid_payload"
        );
        let (status, code) = expected(key);
        check(name, bad, status, code).await;
        // Ping accepts arbitrary parameters, so valid controls can traverse the same
        // recursive guard without violating a tool's closed argument schema.
        let req = McpJsonRpcRequest {
            jsonrpc: "2.0".into(),
            method: "ping".into(),
            id: Some(json!(1)),
            params: good,
        };
        let response = dispatch_stateless_mcp(&state, &ctx, req, 1).await;
        assert_eq!(response.status().as_u16(), 200);
        let body = to_bytes(response.into_body(), 65536).await.unwrap();
        assert_eq!(body.as_ref(), br#"{"id":1,"jsonrpc":"2.0","result":{}}"#);
    }
    assert_eq!(seen.len(), KEYS.len());
    for name in [
        "aifina.query",
        "aifina_bank_post_tx_categorization",
        "aifina_edo_post_primary_doc",
    ] {
        check(name, json!({"items":[{"subjectId":1}]}), 400, BOUNDARY).await;
    }
    for key in ["trusted", "caller_surface"] {
        check(
            name,
            json!({"org_id":1,"items":[{(key):false}]}),
            403,
            DENIED,
        )
        .await;
    }
    for name in [
        "aifina_bank_push_payment_draft",
        "aifina_bank_execute_payment_direct",
        "aifina_bank_push_payroll_registry",
        "aifina_bank_settle_payment_confirm",
        "aifina_tax_submit_tks_signed",
        "aifina_skd_close_seal_bfo_period",
    ] {
        check(
            name,
            json!({"subject_id":1}),
            403,
            "aifina.auth.ai_execution_forbidden",
        )
        .await;
    }
    assert_eq!(activity.0.load(Ordering::Relaxed), 0);
}
