//! Regression tests for read-only KS-2 financial result lookup through real `build_router` (`C68c`, `Z308`, `Z311`).
//!
//! Explicit neighbor stubs:
//! - `StubLookupQuery` stands in for the `SemanticQuery` adapter returning `cns_ks2_act` + `cmd_receipt` rows.
//! - `CountingCommandBus` asserts strictly zero `CommandBus::dispatch` calls across every lookup path.
//!
//! All requests traverse the full 9-barrier `build_router(state)` middleware pipeline (no `Extension(pctx)` bypass).

use super::*;
use crate::{
    ApiConfig, BearerSession, build_router,
    wire::{WireSignatureInput, sibling_host, sibling_test_token},
};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{ActorId, ActorKind, OrgId, ProblemDetails, SessionId, TenantCtx};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, SemanticQuery,
};
use aifina_testkit::license::test_signing_key;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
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
const TOK_ALLOWED: &str = "bearer-c68c-allowed";
const TOK_DENIED: &str = "bearer-c68c-denied";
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

fn make_session(actor_id: &str, role: &str, epoch: u64) -> TestResult<BearerSession> {
    Ok(BearerSession {
        tenant_id: TENANT.parse()?,
        org_id: OrgId::parse(ORG_A)?,
        actor_id: ActorId::parse(actor_id)?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: role.to_owned(),
        policy_epoch: epoch,
        staff_epoch: 1,
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
    })
}

fn make_state(
    query: Arc<dyn SemanticQuery>,
    commands: Arc<CountingCommandBus>,
    epoch: u64,
) -> TestResult<Arc<ApiState>> {
    let mut state =
        ApiState::with_inner_cqrs(Default::default(), commands, query, Default::default());
    state.set_clock_override_epoch_secs(Some(NOW));
    state.set_policy_epoch(&OrgId::parse(ORG_A)?, epoch);
    state.authz.grant_role(
        UserRoleAssignment {
            id: "grant-c68c-allowed".into(),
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
    state.authz.grant_role(
        UserRoleAssignment {
            id: "grant-c68c-denied".into(),
            org_id: OrgId::parse(ORG_A)?,
            user_id: USER_DENIED.into(),
            role_id: "builtin.owner".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "c68c".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    state.register_bearer_session(
        TOK_ALLOWED,
        make_session(USER_ALLOWED, "builtin.chief_accountant", epoch)?,
    );
    state.register_bearer_session(
        TOK_DENIED,
        make_session(USER_DENIED, "builtin.owner", epoch)?,
    );
    let sk = test_signing_key();
    state.bind_wire_key(
        "cns",
        sk.verifying_key(),
        TENANT.parse()?,
        OrgId::parse(ORG_A)?,
    );
    state.sibling_verifying_keys = sibling_test_token(NOW, NOW + 45, |_| {}).1;
    Ok(Arc::new(state))
}

async fn call_with_header(
    app: &Router,
    query: &str,
    header_name: &str,
    header_value: &str,
) -> TestResult<(u16, Value)> {
    let uri = format!("{KS_PACKAGE_LOOKUP_PATH}?{query}");
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(uri)
                .header(header_name, header_value)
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
async fn z308_two_revisions_zero_writes_and_unverified_rev3_via_build_router() -> TestResult {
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
    let app = build_router(Arc::clone(&state));
    let auth = format!("Bearer {TOK_ALLOWED}");

    // Rev 2 returns confirmed document and receipt through real build_router without POST ks_packages.
    let q2 = format!(
        "contractUuid={CONTRACT_UUID}&stageNumber=1&ks2ActId={ACT_REV2}&revisionNo=2&basisKeySha256={BASIS_REV2}"
    );
    let (s2, b2) = call_with_header(&app, &q2, "Authorization", &auth).await?;
    assert_eq!(s2, 200, "{b2}");
    assert_eq!(b2["provenLink"], true);
    assert_eq!(b2["documentId"], DOC_REV2);
    assert_eq!(b2["cmdReceiptId"], RCP_REV2);
    assert_eq!(b2["effectsCreated"], 0);
    assert_eq!(b2["permissionsVersion"], "policy-epoch-7");

    // Rev 3 on the same stage has no proven receipt yet.
    let q3 = format!(
        "contractUuid={CONTRACT_UUID}&stageNumber=1&ks2ActId={ACT_REV3}&revisionNo=3&basisKeySha256={BASIS_REV3}"
    );
    let (s3, b3) = call_with_header(&app, &q3, "Authorization", &auth).await?;
    assert_eq!(s3, 200, "{b3}");
    assert_eq!(b3["provenLink"], false);
    assert_eq!(b3["status"], "not_found_unverified");
    assert_eq!(b3["documentId"], Value::Null);
    assert_eq!(b3["cmdReceiptId"], Value::Null);
    assert_eq!(b3["effectsCreated"], 0);

    // Stage alone without ks2ActId or revisionNo fails closed with 422.
    let (ss, bs) = call_with_header(
        &app,
        &format!("contractUuid={CONTRACT_UUID}&stageNumber=1"),
        "Authorization",
        &auth,
    )
    .await?;
    assert_eq!(ss, 422, "{bs}");
    assert_eq!(
        bs["code"],
        "aifina.construction.stage_only_cannot_resolve_revision"
    );
    assert_eq!(bs["effectsCreated"], 0);

    // Stale policy epoch fails closed with 409.
    state.set_policy_epoch(&OrgId::parse(ORG_A)?, 8);
    let (se, be) = call_with_header(&app, &q2, "Authorization", &auth).await?;
    assert_eq!(se, 409, "{be}");
    assert_eq!(cmds.dispatches.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn z311_auth_paths_foreign_org_stale_and_ambiguous_via_build_router() -> TestResult {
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
    let app = build_router(Arc::clone(&state));
    let q2 = format!("contractUuid={CONTRACT_UUID}&stageNumber=1&ks2ActId={ACT_REV2}&revisionNo=2");

    // Actor without doc.primary.read is denied with 403 and permissionsVersion through real middleware.
    let (sd, bd) =
        call_with_header(&app, &q2, "Authorization", &format!("Bearer {TOK_DENIED}")).await?;
    assert_eq!(sd, 403, "{bd}");
    assert_eq!(bd["permissionsVersion"], "policy-epoch-9");
    assert_eq!(bd["effectsCreated"], 0);

    // Allowed actor: foreign org row hidden (anti-oracle not_found_unverified).
    let auth = format!("Bearer {TOK_ALLOWED}");
    let (sf, bf) = call_with_header(&app, &q2, "Authorization", &auth).await?;
    assert_eq!(sf, 200, "{bf}");
    assert_eq!(bf["provenLink"], false);
    assert_eq!(bf["documentId"], Value::Null);
    assert_eq!(bf["cmdReceiptId"], Value::Null);

    // Mismatched expectedOrgId -> 403.
    let (so, bo) = call_with_header(
        &app,
        &format!("{q2}&expectedOrgId={ORG_B}"),
        "Authorization",
        &auth,
    )
    .await?;
    assert_eq!(so, 403, "{bo}");
    assert_eq!(bo["code"], "aifina.construction.org_scope_mismatch");

    // Stale rev 2 returned for rev 3 request -> 409 mismatch.
    let q3 = format!("contractUuid={CONTRACT_UUID}&stageNumber=1&ks2ActId={ACT_REV3}&revisionNo=3");
    let (sm, bm) = call_with_header(&app, &q3, "Authorization", &auth).await?;
    assert_eq!(sm, 409, "{bm}");
    assert_eq!(bm["code"], "aifina.construction.ks2_correlation_mismatch");
    assert_eq!(bm["effectsCreated"], 0);

    // Ambiguous multiple rows -> 409.
    let qa = format!(
        "contractUuid={CONTRACT_UUID}&stageNumber=1&ks2ActId=0195a000-0000-7000-8000-000000000209&revisionNo=2"
    );
    let (sa, ba) = call_with_header(&app, &qa, "Authorization", &auth).await?;
    assert_eq!(sa, 409, "{ba}");
    assert_eq!(ba["code"], "aifina.construction.ambiguous_ks2_revision");

    // Raw X-Axioma-Wire-Signature MUST NOT grant access to lookup (cannot bypass human/sibling role check).
    let sk = test_signing_key();
    let target = format!("{KS_PACKAGE_LOOKUP_PATH}?{q2}");
    let sig = WireSignatureInput {
        method: "GET",
        target: &target,
        timestamp_secs: NOW,
        nonce: "c68c-wire-denied-01",
        jcs_body: b"null",
    }
    .header_value("cns", &sk);
    let (sw, bw) = call_with_header(&app, &q2, "X-Axioma-Wire-Signature", &sig).await?;
    assert_eq!(sw, 401, "{bw}");

    // Sibling token without configured authority fails closed with 403.
    let (sib_unauth, _) = sibling_test_token(NOW, NOW + 45, |c| {
        c["jti"] = json!("c68c-sib-no-authority");
        c["subject_id"] = json!(USER_ALLOWED);
        c["active_role_id"] = json!("builtin.chief_accountant");
        c["aifina_policy_epoch"] = json!(9);
    });
    let (ssib_u, bsib_u) =
        call_with_header(&app, &q2, "X-Axioma-Sibling-Token", &sib_unauth).await?;
    assert_eq!(ssib_u, 403, "{bsib_u}");

    assert_eq!(cmds.dispatches.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn z311_sibling_token_auth_via_build_router() -> TestResult {
    let cmds = Arc::new(CountingCommandBus {
        dispatches: AtomicUsize::new(0),
    });
    let query = Arc::new(StubLookupQuery {
        handler: Box::new(|_ctx, req| {
            let act_id = req.filters.get("ks2ActId").and_then(Value::as_str);
            let rows = if act_id == Some(ACT_REV2) {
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
    let cmd_bus: Arc<dyn CommandBus> = cmds.clone();
    let mut state =
        ApiState::with_inner_cqrs(Default::default(), cmd_bus, query, Default::default());
    let (_dir, _host) = sibling_host::configure(&mut state).await?;
    state.set_clock_override_epoch_secs(Some(NOW));
    state.sibling_verifying_keys = sibling_test_token(NOW, NOW + 45, |_| {}).1;
    let app = build_router(Arc::new(state));
    let q2 = format!(
        "contractUuid={CONTRACT_UUID}&stageNumber=1&ks2ActId={ACT_REV2}&revisionNo=2&basisKeySha256={BASIS_REV2}"
    );

    // Real SQLite sibling authority + role_chief_accountant reaches handler via build_router.
    let (sib_ok, _) = sibling_test_token(NOW, NOW + 45, |c| {
        c["jti"] = json!("c68c-sib-ok");
        c["active_role_id"] = json!("role_chief_accountant");
    });
    let (ssib, bsib) = call_with_header(&app, &q2, "X-Axioma-Sibling-Token", &sib_ok).await?;
    assert_eq!(ssib, 200, "{bsib}");
    assert_eq!(bsib["provenLink"], true);
    assert_eq!(bsib["documentId"], DOC_REV2);
    assert_eq!(bsib["cmdReceiptId"], RCP_REV2);
    assert_eq!(bsib["effectsCreated"], 0);

    // Unknown/unauthorized role in sibling token is denied fail-closed with 403.
    let (sib_denied, _) = sibling_test_token(NOW, NOW + 45, |c| {
        c["jti"] = json!("c68c-sib-denied");
        c["active_role_id"] = json!("role_unauthorized");
    });
    let (ssib_d, bsib_d) =
        call_with_header(&app, &q2, "X-Axioma-Sibling-Token", &sib_denied).await?;
    assert_eq!(ssib_d, 403, "{bsib_d}");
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
