//! Regression tests for read-only KS-2 financial result lookup (`C68c`, `Z308`, `Z311`).
//!
//! Explicit neighbor stubs:
//! - `StubLookupQuery` stands in for the `SemanticQuery` adapter returning `cns_ks2_act` + `cmd_receipt` rows.
//! - `CountingCommandBus` asserts strictly zero `CommandBus::dispatch` calls across every lookup path.

use super::*;
use crate::{ApiConfig, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{ActorId, ActorKind, OrgId, ProblemDetails, SessionId, TenantCtx};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, SemanticQuery,
};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
    routing::get,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000;
const TENANT: &str = "ten_01J00000000000000000000001";
const ORG_A: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J00000000000000000000002";
const USER_ALLOWED: &str = "usr_01J00000000000000000000001";
const USER_DENIED: &str = "usr_01J00000000000000000000009";
const CONTRACT_UUID: &str = "0195a000-abcd-7ef0-8abc-def012345678";
const ACT_REV2: &str = "0195a000-0000-7000-8000-000000000202";
const ACT_REV3: &str = "0195a000-0000-7000-8000-000000000203";
const BASIS_REV2: &str = "6c3c707c5048505eb5d10e545ea75068ab35d9380179e2fefe73b367fc930261";
const BASIS_REV3: &str = "8234e7844c80460b4d03513040196a1e8b33cc6f778cc8676fa557926b9b70bb";
const DOC_REV2: &str = "doc_01JNE94K3M2N5P6Q7R8S9T0V22";
const RCP_REV2: &str = "rcp_01JNE94K3M2N5P6Q7R8S9T0V22";

struct CountingCommandBus {
    dispatches: AtomicUsize,
}

impl CommandBus for CountingCommandBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        self.dispatches.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Err(aifina_bridges::sibling::unavailable(
                "lookup must never write",
            ))
        })
    }
}

type QueryFn =
    Box<dyn Fn(&TenantCtx, &QueryRequest) -> Result<QueryPage, ProblemDetails> + Send + Sync>;

struct StubLookupQuery {
    handler: QueryFn,
}

impl SemanticQuery for StubLookupQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        let res = (self.handler)(ctx, &query);
        Box::pin(async move { res })
    }
}

fn make_state(
    query: Arc<dyn SemanticQuery>,
    commands: Arc<CountingCommandBus>,
    epoch: u64,
) -> TestResult<Arc<ApiState>> {
    let state = ApiState::with_inner_cqrs(Default::default(), commands, query, Default::default());
    state.set_clock_override_epoch_secs(Some(NOW));
    state.set_policy_epoch(&OrgId::parse(ORG_A)?, epoch);
    state.authz.grant_role(
        UserRoleAssignment {
            id: "grant-c68c".into(),
            org_id: OrgId::parse(ORG_A)?,
            user_id: USER_ALLOWED.into(),
            role_id: "builtin.chief_accountant".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "c68c".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    Ok(Arc::new(state))
}

fn make_pctx(
    org_id: &str,
    actor_id: &str,
    role: &str,
    epoch: u64,
) -> TestResult<PipelineRequestContext> {
    let mut ctx = aifina_testkit::human_ctx(role);
    ctx.tenant_id = TENANT.parse()?;
    ctx.org_id = OrgId::parse(org_id)?;
    ctx.actor_id = ActorId::parse(actor_id)?;
    ctx.actor_kind = ActorKind::Human;
    ctx.active_role_id = role.to_owned();
    ctx.session_id = SessionId::generate();
    ctx.policy_epoch = epoch;
    let rls_prologue = crate::build_validated_8guc_prologue(&ctx, false, 1)?;
    Ok(PipelineRequestContext {
        tenant_ctx: ctx,
        rls_prologue,
        parsed_body: Value::Null,
        traceparent: String::new(),
        idempotency_claim: None,
        human_actor_proof: None,
        held_shared_pod_permit: false,
        partner_binding: None,
        partner_context: None,
        distributed_epochs: None,
    })
}

async fn call_lookup(
    state: Arc<ApiState>,
    pctx: PipelineRequestContext,
    query: &str,
) -> TestResult<(u16, Value)> {
    let app = Router::new()
        .route(KS_PACKAGE_LOOKUP_PATH, get(ks_package_lookup))
        .layer(Extension(pctx))
        .with_state(state);
    let uri = format!("{KS_PACKAGE_LOOKUP_PATH}?{query}");
    let res = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(uri)
                .body(Body::empty())?,
        )
        .await?;
    let status = res.status().as_u16();
    let body = to_bytes(res.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&body)?))
}

fn rev2_row(org_id: &str) -> Value {
    json!({
        "orgId": org_id,
        "contractUuid": CONTRACT_UUID,
        "stageNumber": 1,
        "ks2ActId": ACT_REV2,
        "revisionNo": 2,
        "basisKeySha256": BASIS_REV2,
        "status": "accepted",
        "documentId": DOC_REV2,
        "cmdReceiptId": RCP_REV2,
        "postingJournalId": "jrn_01JNE94K3M2N5P6Q7R8S9T0V22",
    })
}

#[tokio::test]
async fn z308_two_revisions_zero_writes_and_unverified_rev3() -> TestResult {
    let cmds = Arc::new(CountingCommandBus {
        dispatches: AtomicUsize::new(0),
    });
    let query = Arc::new(StubLookupQuery {
        handler: Box::new(|_ctx, req| {
            let act_id = req.filters.get("ks2ActId").and_then(Value::as_str);
            let rev = req.filters.get("revisionNo").and_then(Value::as_u64);
            let rows = if act_id == Some(ACT_REV2) && rev == Some(2) {
                vec![rev2_row(ORG_A)]
            } else {
                vec![]
            };
            Ok(QueryPage {
                data: json!({ "rows": rows }),
                next_cursor: None,
            })
        }),
    });
    let state = make_state(query, Arc::clone(&cmds), 7)?;
    let pctx = make_pctx(ORG_A, USER_ALLOWED, "builtin.chief_accountant", 7)?;

    // Rev 2 returns confirmed document and receipt without calling POST ks_packages.
    let q2 = format!(
        "contractUuid={CONTRACT_UUID}&stageNumber=1&ks2ActId={ACT_REV2}&revisionNo=2&basisKeySha256={BASIS_REV2}"
    );
    let (s2, b2) = call_lookup(Arc::clone(&state), pctx.clone(), &q2).await?;
    assert_eq!(s2, 200);
    assert_eq!(b2["provenLink"], true);
    assert_eq!(b2["documentId"], DOC_REV2);
    assert_eq!(b2["cmdReceiptId"], RCP_REV2);
    assert_eq!(b2["effectsCreated"], 0);
    assert_eq!(b2["permissionsVersion"], "policy-epoch-7");

    // Rev 3 on the same stage has no proven receipt yet.
    let q3 = format!(
        "contractUuid={CONTRACT_UUID}&stageNumber=1&ks2ActId={ACT_REV3}&revisionNo=3&basisKeySha256={BASIS_REV3}"
    );
    let (s3, b3) = call_lookup(Arc::clone(&state), pctx.clone(), &q3).await?;
    assert_eq!(s3, 200);
    assert_eq!(b3["provenLink"], false);
    assert_eq!(b3["status"], "not_found_unverified");
    assert_eq!(b3["documentId"], Value::Null);
    assert_eq!(b3["cmdReceiptId"], Value::Null);
    assert_eq!(b3["effectsCreated"], 0);

    // Stage alone without ks2ActId or revisionNo fails closed with 422.
    let (ss, bs) = call_lookup(
        state,
        pctx,
        &format!("contractUuid={CONTRACT_UUID}&stageNumber=1"),
    )
    .await?;
    assert_eq!(ss, 422);
    assert_eq!(
        bs["code"],
        "aifina.construction.stage_only_cannot_resolve_revision"
    );
    assert_eq!(bs["effectsCreated"], 0);
    assert_eq!(cmds.dispatches.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn z311_missing_primary_doc_read_foreign_org_stale_and_ambiguous_fail_closed() -> TestResult {
    let cmds = Arc::new(CountingCommandBus {
        dispatches: AtomicUsize::new(0),
    });
    let query = Arc::new(StubLookupQuery {
        handler: Box::new(|_ctx, req| {
            let act_id = req.filters.get("ks2ActId").and_then(Value::as_str);
            let rows = match act_id {
                Some(ACT_REV2) => vec![rev2_row(ORG_B)], // foreign org leak simulation
                Some(ACT_REV3) => vec![rev2_row(ORG_A)], // stale rev 2 reply for rev 3 query
                _ => vec![rev2_row(ORG_A), rev2_row(ORG_A)], // ambiguous multiple
            };
            Ok(QueryPage {
                data: json!({ "rows": rows }),
                next_cursor: None,
            })
        }),
    });
    let state = make_state(query, Arc::clone(&cmds), 9)?;

    // Actor without doc.primary.read is denied with 403 and permissionsVersion.
    let denied_pctx = make_pctx(ORG_A, USER_DENIED, "builtin.viewer", 9)?;
    let q2 = format!("contractUuid={CONTRACT_UUID}&stageNumber=1&ks2ActId={ACT_REV2}&revisionNo=2");
    let (sd, bd) = call_lookup(Arc::clone(&state), denied_pctx, &q2).await?;
    assert_eq!(sd, 403);
    assert_eq!(bd["permissionsVersion"], "policy-epoch-9");
    assert_eq!(bd["effectsCreated"], 0);

    // Allowed actor: foreign org row hidden (anti-oracle not_found_unverified).
    let ok_pctx = make_pctx(ORG_A, USER_ALLOWED, "builtin.chief_accountant", 9)?;
    let (sf, bf) = call_lookup(Arc::clone(&state), ok_pctx.clone(), &q2).await?;
    assert_eq!(sf, 200);
    assert_eq!(bf["provenLink"], false);
    assert_eq!(bf["documentId"], Value::Null);
    assert_eq!(bf["cmdReceiptId"], Value::Null);

    // Mismatched expectedOrgId -> 403.
    let (so, bo) = call_lookup(
        Arc::clone(&state),
        ok_pctx.clone(),
        &format!("{q2}&expectedOrgId={ORG_B}"),
    )
    .await?;
    assert_eq!(so, 403);
    assert_eq!(bo["code"], "aifina.construction.org_scope_mismatch");

    // Stale rev 2 returned for rev 3 request -> 409 mismatch.
    let q3 = format!("contractUuid={CONTRACT_UUID}&stageNumber=1&ks2ActId={ACT_REV3}&revisionNo=3");
    let (sm, bm) = call_lookup(Arc::clone(&state), ok_pctx.clone(), &q3).await?;
    assert_eq!(sm, 409);
    assert_eq!(bm["code"], "aifina.construction.ks2_correlation_mismatch");
    assert_eq!(bm["effectsCreated"], 0);

    // Ambiguous multiple rows -> 409.
    let qa = format!(
        "contractUuid={CONTRACT_UUID}&stageNumber=1&ks2ActId=0195a000-0000-7000-8000-000000000209&revisionNo=2"
    );
    let (sa, ba) = call_lookup(state, ok_pctx, &qa).await?;
    assert_eq!(sa, 409);
    assert_eq!(ba["code"], "aifina.construction.ambiguous_ks2_revision");
    assert_eq!(cmds.dispatches.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn router_rejects_unauthenticated_and_post_method() -> TestResult {
    let app = build_router(Arc::new(ApiState::new(
        ApiConfig::default(),
        Default::default(),
    )));
    let res_unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("{KS_PACKAGE_LOOKUP_PATH}?contractUuid={CONTRACT_UUID}&stageNumber=1&ks2ActId={ACT_REV2}&revisionNo=2"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(res_unauth.status().as_u16(), 401);

    let res_post = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(KS_PACKAGE_LOOKUP_PATH)
                .body(Body::empty())?,
        )
        .await?;
    assert!(matches!(res_post.status().as_u16(), 401 | 405));
    Ok(())
}
