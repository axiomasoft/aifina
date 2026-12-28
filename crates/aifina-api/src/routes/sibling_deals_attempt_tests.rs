//! Unit and live HTTP/SQLite regression tests for C49b durable attempt query (`Z289`, `Z290`, `Z292`).
//!
//! Uses explicit local `SemanticQuery` substitutes for PG C48b rows (`pending`, `confirmed_absent`,
//! mid-flight `p7 -> p9` delay, foreign `O`/`D`, outage `503`) plus real encrypted SQLite + Axum
//! `build_router` verification through `SiblingSqliteSemanticQuery`.

use super::*;
use crate::{
    ApiConfig, ApiState, build_router,
    middleware::PipelineRequestContext,
    wire::{sibling_host, sibling_test_token},
};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, SemanticQuery,
};
use axum::body::{Body, to_bytes};
use axum::extract::{Extension, Path, Query, State};
use axum::http::Request;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000;
const TENANT: &str = "ten_01J00000000000000000000001";
const ORG_A: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J00000000000000000000002";
const USER: &str = "usr_01J00000000000000000000001";
const USER_DENIED: &str = "usr_01J00000000000000000000009";
const DEAL_A: &str = "01963a80-7c10-7000-8000-0000000000da";
const DEAL_B: &str = "01963a80-7c10-7000-8000-0000000000db";
const DOC_P3: &str = "doc_00000000000000000000000003";
const DIR: &str = "dir_00000000000000000000000006";

struct NoopCommandBus;
impl CommandBus for NoopCommandBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async { Err(aifina_bridges::sibling::unavailable("unused in read test")) })
    }
}

type QueryHook =
    Box<dyn Fn(&TenantCtx, &QueryRequest) -> Result<QueryPage, ProblemDetails> + Send + Sync>;

struct StubAttemptQuery {
    hook: Mutex<Option<QueryHook>>,
}

impl StubAttemptQuery {
    fn new(
        f: impl Fn(&TenantCtx, &QueryRequest) -> Result<QueryPage, ProblemDetails>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            hook: Mutex::new(Some(Box::new(f))),
        }
    }
}

impl SemanticQuery for StubAttemptQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        let res = self
            .hook
            .lock()
            .map_err(|_| aifina_bridges::sibling::unavailable("stub lock poisoned"))
            .and_then(|g| {
                let f = g
                    .as_ref()
                    .ok_or_else(|| aifina_bridges::sibling::unavailable("missing hook"))?;
                f(ctx, &query)
            });
        Box::pin(async move { res })
    }
}

fn make_state(query: Arc<dyn SemanticQuery>, epoch: u64) -> TestResult<Arc<ApiState>> {
    let state = ApiState::with_inner_cqrs(
        Default::default(),
        Arc::new(NoopCommandBus),
        query,
        Default::default(),
    );
    state.set_clock_override_epoch_secs(Some(NOW));
    state.set_policy_epoch(&OrgId::parse(ORG_A)?, epoch);
    state.authz.grant_role(
        UserRoleAssignment {
            id: "grant-c49b".into(),
            org_id: OrgId::parse(ORG_A)?,
            user_id: USER.into(),
            role_id: "builtin.chief_accountant".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "c49b".into(),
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
    ctx.visible_direction_ids = DIR.to_owned();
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

fn fixtures() -> TestResult<(String, String, String, CommandReceiptId)> {
    let basis = jcs_sha256_hex(&json!({"sourceId": "X", "part": "P3", "dealId": DEAL_A}))?;
    let h4 = jcs_sha256_hex(&json!({"gross": {"minor": "34050", "currency": "RUB"}}))?;
    let k4 = jcs_sha256_hex(&json!({"basis": basis, "revision": 4}))?;
    Ok((basis, h4, k4, CommandReceiptId::generate()))
}

async fn invoke_attempt(
    state: Arc<ApiState>,
    pctx: PipelineRequestContext,
    deal_uuid: &str,
    attempt_key: &str,
    qs: &str,
) -> TestResult<(u16, Value)> {
    let uri = if qs.is_empty() {
        format!("/?{}", "")
    } else {
        format!("/?{qs}")
    };
    let req: Request<()> = Request::builder().uri(uri).body(())?;
    let query = Query::<AttemptQuery>::try_from_uri(req.uri());
    let resp = attempt_status(
        State(state),
        Extension(pctx),
        Path((deal_uuid.to_owned(), attempt_key.to_owned())),
        query.map_err(|_| {
            // Fall back to empty query rejection via axum isn't directly constructible here.
            unreachable!("valid test query string expected")
        }),
    )
    .await;
    let status = resp.status().as_u16();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await?;
    let val: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(bytes.as_ref(), canonicalize_jcs_string(&val)?.as_bytes());
    Ok((status, val))
}

#[tokio::test]
async fn z289_session_independent_recovery_verifies_basis_digest_and_hides_mismatches() -> TestResult
{
    let (basis, h4, k4, q4) = fixtures()?;
    let (_, altered_h4, _, _) = {
        let b = basis.clone();
        let alt = jcs_sha256_hex(&json!({"gross": {"minor": "33550", "currency": "RUB"}}))?;
        (b, alt, k4.clone(), q4.clone())
    };
    let (b_clone, h4_clone, k4_clone, q4_clone) =
        (basis.clone(), h4.clone(), k4.clone(), q4.clone());
    let committed_stub = Arc::new(StubAttemptQuery::new(move |_, _| {
        Ok(QueryPage {
            data: json!({
                "schemaVersion": "2.0",
                "outcome": "committed",
                "orgId": ORG_A,
                "dealId": DEAL_A,
                "basisKeySha256": b_clone,
                "attemptKey": k4_clone,
                "bodyDigestSha256": h4_clone,
                "state": "DRAFT",
                "documentVersion": 1,
                "invoiceId": DOC_P3,
                "cmdReceiptId": q4_clone.to_string(),
            }),
            next_cursor: None,
        })
    }));

    // Brand-new Replica B (new ApiState, new session_id, 0 seat leases).
    let state = make_state(committed_stub.clone(), 7)?;
    let pctx = make_pctx(ORG_A, USER, "builtin.chief_accountant", 7)?;
    let (status, body) = invoke_attempt(
        state.clone(),
        pctx,
        DEAL_A,
        &k4,
        &format!(
            "basisKeySha256={basis}&bodyDigestSha256={h4}&expectedPolicyEpoch=7&schemaVersion=2.0"
        ),
    )
    .await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["outcome"], json!("committed"));
    assert_eq!(body["data"]["retryAllowed"], json!(false));
    assert_eq!(body["data"]["digestVerified"], json!(true));
    assert_eq!(body["data"]["invoiceId"], json!(DOC_P3));
    assert_eq!(body["data"]["cmdReceiptId"], json!(q4.to_string()));
    assert_eq!(body["data"]["seatAcquired"], json!(false));
    assert_eq!(state.sibling_write_guard().seat_acquires_by_read(), 0);

    // Spoofed org O_B != O_A -> uniform 404, zero leak of d / q4.
    let state_b = make_state(committed_stub.clone(), 7)?;
    state_b.set_policy_epoch(&OrgId::parse(ORG_B)?, 7);
    state_b.authz.grant_role(
        UserRoleAssignment {
            id: "grant-c49b-b".into(),
            org_id: OrgId::parse(ORG_B)?,
            user_id: USER.into(),
            role_id: "builtin.chief_accountant".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "c49b".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    let (s_o, b_o) = invoke_attempt(
        state_b,
        make_pctx(ORG_B, USER, "builtin.chief_accountant", 7)?,
        DEAL_A,
        &k4,
        &format!("basisKeySha256={basis}&bodyDigestSha256={h4}"),
    )
    .await?;
    assert_eq!(s_o, 404, "{b_o}");
    assert_eq!(b_o["code"], json!("aifina.resource.not_found"));
    assert!(!b_o.to_string().contains(DOC_P3));

    // Spoofed deal D_B != D_A -> uniform 404, zero leak of d / q4.
    let (s_d, b_d) = invoke_attempt(
        state.clone(),
        make_pctx(ORG_A, USER, "builtin.chief_accountant", 7)?,
        DEAL_B,
        &k4,
        &format!("basisKeySha256={basis}&bodyDigestSha256={h4}"),
    )
    .await?;
    assert_eq!(s_d, 404, "{b_d}");
    assert_eq!(b_d["code"], json!("aifina.resource.not_found"));
    assert!(!b_d.to_string().contains(DOC_P3));
    assert!(!b_d.to_string().contains(&q4.to_string()));

    // Spoofed h4 -> 409 attempt_conflict with authorized comparison, retryAllowed=false.
    let (s_h, b_h) = invoke_attempt(
        state.clone(),
        make_pctx(ORG_A, USER, "builtin.chief_accountant", 7)?,
        DEAL_A,
        &k4,
        &format!("basisKeySha256={basis}&bodyDigestSha256={altered_h4}"),
    )
    .await?;
    assert_eq!(s_h, 409, "{b_h}");
    assert_eq!(b_h["code"], json!("aifina.sibling.attempt_conflict"));
    assert!(
        b_h["hint"]
            .as_str()
            .unwrap_or("")
            .contains("\"retryAllowed\":false")
    );

    // Missing h4 -> 503 comparison_unavailable (cannot verify h4, retry disallowed).
    let (s_nh, b_nh) = invoke_attempt(
        state.clone(),
        make_pctx(ORG_A, USER, "builtin.chief_accountant", 7)?,
        DEAL_A,
        &k4,
        &format!("basisKeySha256={basis}"),
    )
    .await?;
    assert_eq!(s_nh, 503, "{b_nh}");
    assert!(
        b_nh["hint"]
            .as_str()
            .unwrap_or("")
            .contains("\"retryAllowed\":false")
    );

    // Missing doc.primary.read -> 403, zero leak.
    let (s_403, b_403) = invoke_attempt(
        state,
        make_pctx(ORG_A, USER_DENIED, "builtin.unknown_no_read", 7)?,
        DEAL_A,
        &k4,
        &format!("basisKeySha256={basis}&bodyDigestSha256={h4}"),
    )
    .await?;
    assert_eq!(s_403, 403, "{b_403}");
    assert!(!b_403.to_string().contains(DOC_P3));
    Ok(())
}

#[tokio::test]
async fn z290_separates_404_outage_pending_partial_and_proven_absent() -> TestResult {
    let (basis, h4, k4, _) = fixtures()?;
    let qs = format!("basisKeySha256={basis}&bodyDigestSha256={h4}&expectedPolicyEpoch=7");

    // 1. 404 NEVER proves absence or allows retry.
    let st_404 = make_state(
        Arc::new(StubAttemptQuery::new(|_, _| Err(deal::hidden()))),
        7,
    )?;
    let (s, b) = invoke_attempt(
        st_404,
        make_pctx(ORG_A, USER, "builtin.chief_accountant", 7)?,
        DEAL_A,
        &k4,
        &qs,
    )
    .await?;
    assert_eq!(s, 404, "{b}");
    assert!(
        b["hint"]
            .as_str()
            .unwrap_or("")
            .contains("\"retryAllowed\":false")
    );

    // 2. 503 outage -> unknown, retryAllowed=false.
    let st_503 = make_state(
        Arc::new(StubAttemptQuery::new(|_, _| {
            Err(aifina_bridges::sibling::unavailable("pg down"))
        })),
        7,
    )?;
    let (s, b) = invoke_attempt(
        st_503,
        make_pctx(ORG_A, USER, "builtin.chief_accountant", 7)?,
        DEAL_A,
        &k4,
        &qs,
    )
    .await?;
    assert_eq!(s, 503, "{b}");
    assert!(
        b["hint"]
            .as_str()
            .unwrap_or("")
            .contains("\"retryAllowed\":false")
    );

    // 3. Pending -> 202, retryAllowed=false.
    let k_p = k4.clone();
    let b_p = basis.clone();
    let st_pend = make_state(
        Arc::new(StubAttemptQuery::new(move |_, _| {
            Ok(QueryPage {
                data: json!({"outcome":"pending","orgId":ORG_A,"dealId":DEAL_A,"attemptKey":k_p,"basisKeySha256":b_p}),
                next_cursor: None,
            })
        })),
        7,
    )?;
    let (s, b) = invoke_attempt(
        st_pend,
        make_pctx(ORG_A, USER, "builtin.chief_accountant", 7)?,
        DEAL_A,
        &k4,
        &qs,
    )
    .await?;
    assert_eq!(s, 202, "{b}");
    assert_eq!(b["data"]["outcome"], json!("pending"));
    assert_eq!(b["data"]["retryAllowed"], json!(false));

    // 4. Unproven absence (partialEffectsCount=1 or oldDeliveryExcluded=false or writerCurrent=false) -> 202 unknown.
    for (excluded, current, partial) in [(true, true, 1u64), (false, true, 0), (true, false, 0)] {
        let k_a = k4.clone();
        let b_a = basis.clone();
        let st = make_state(
            Arc::new(StubAttemptQuery::new(move |_, _| {
                Ok(QueryPage {
                    data: json!({
                        "outcome":"confirmed_absent",
                        "orgId":ORG_A,
                        "dealId":DEAL_A,
                        "attemptKey":k_a,
                        "basisKeySha256":b_a,
                        "confirmedAbsent":true,
                        "oldDeliveryExcluded":excluded,
                        "writerCurrent":current,
                        "partialEffectsCount":partial,
                        "policyEpoch":7,
                    }),
                    next_cursor: None,
                })
            })),
            7,
        )?;
        let (s, b) = invoke_attempt(
            st,
            make_pctx(ORG_A, USER, "builtin.chief_accountant", 7)?,
            DEAL_A,
            &k4,
            &qs,
        )
        .await?;
        assert_eq!(s, 202, "case ({excluded},{current},{partial}): {b}");
        assert_eq!(b["data"]["outcome"], json!("unknown"));
        assert_eq!(b["data"]["retryAllowed"], json!(false));
    }

    // 5. Proven absence with ALL writer proofs -> 200 confirmed_absent, retryAllowed=true.
    let k_ok = k4.clone();
    let b_ok = basis.clone();
    let st_ok = make_state(
        Arc::new(StubAttemptQuery::new(move |_, _| {
            Ok(QueryPage {
                data: json!({
                    "outcome":"confirmed_absent",
                    "orgId":ORG_A,
                    "dealId":DEAL_A,
                    "attemptKey":k_ok,
                    "basisKeySha256":b_ok,
                    "confirmedAbsent":true,
                    "oldDeliveryExcluded":true,
                    "writerCurrent":true,
                    "partialEffectsCount":0,
                    "policyEpoch":7,
                }),
                next_cursor: None,
            })
        })),
        7,
    )?;
    let (s, b) = invoke_attempt(
        st_ok,
        make_pctx(ORG_A, USER, "builtin.chief_accountant", 7)?,
        DEAL_A,
        &k4,
        &qs,
    )
    .await?;
    assert_eq!(s, 200, "{b}");
    assert_eq!(b["data"]["outcome"], json!("confirmed_absent"));
    assert_eq!(b["data"]["retryAllowed"], json!(true));
    assert_eq!(b["data"]["partialEffectsCount"], json!(0));
    Ok(())
}

#[tokio::test]
async fn z292_mid_flight_policy_epoch_drift_hides_stale_p7_response() -> TestResult {
    let (basis, h4, k4, q4) = fixtures()?;
    let (b_c, h4_c, k4_c, q4_c) = (basis.clone(), h4.clone(), k4.clone(), q4.clone());
    let state_slot: Arc<Mutex<Option<Arc<ApiState>>>> = Arc::new(Mutex::new(None));
    let slot_for_hook = Arc::clone(&state_slot);
    let q = Arc::new(StubAttemptQuery::new(move |_, _| {
        // Simulate p7 -> p9 revocation arriving while the read is in flight.
        if let Some(st) = slot_for_hook.lock().ok().and_then(|g| g.clone())
            && let Ok(org_a) = OrgId::parse(ORG_A)
        {
            st.set_policy_epoch(&org_a, 9);
        }
        Ok(QueryPage {
            data: json!({
                "schemaVersion":"2.0",
                "outcome":"committed",
                "orgId":ORG_A,
                "dealId":DEAL_A,
                "basisKeySha256":b_c,
                "attemptKey":k4_c,
                "bodyDigestSha256":h4_c,
                "state":"DRAFT",
                "documentVersion":1,
                "invoiceId":DOC_P3,
                "cmdReceiptId":q4_c.to_string(),
            }),
            next_cursor: None,
        })
    }));
    let state = make_state(q, 7)?;
    *state_slot.lock().map_err(|_| "lock poisoned")? = Some(state.clone());

    let (s, b) = invoke_attempt(
        state.clone(),
        make_pctx(ORG_A, USER, "builtin.chief_accountant", 7)?,
        DEAL_A,
        &k4,
        &format!("basisKeySha256={basis}&bodyDigestSha256={h4}&expectedPolicyEpoch=7"),
    )
    .await?;
    assert_eq!(s, 409, "{b}");
    assert_eq!(b["code"], json!("axioma.auth.policy_epoch_stale"));
    assert!(b["hint"].as_str().unwrap_or("").contains("\"hidden\":true"));
    assert!(!b.to_string().contains(DOC_P3));

    // Stale expectedPolicyEpoch=7 after p9 -> 409 before hitting SemanticQuery.
    let (s2, b2) = invoke_attempt(
        state.clone(),
        make_pctx(ORG_A, USER, "builtin.chief_accountant", 9)?,
        DEAL_A,
        &k4,
        &format!("basisKeySha256={basis}&bodyDigestSha256={h4}&expectedPolicyEpoch=7"),
    )
    .await?;
    assert_eq!(s2, 409, "{b2}");
    assert_eq!(b2["code"], json!("axioma.auth.policy_epoch_stale"));
    assert_eq!(state.sibling_write_guard().seat_acquires_by_read(), 0);
    Ok(())
}

#[tokio::test]
async fn z289_http_sqlite_attempt_endpoint_reads_v2_pending_legacy_and_missing() -> TestResult {
    let mut state = ApiState::new(ApiConfig::default(), Default::default());
    let (_dir, host) = sibling_host::configure(&mut state).await?;
    state.set_clock_override_epoch_secs(Some(NOW));
    state.sibling_verifying_keys = sibling_test_token(NOW, NOW + 45, |_| {}).1;
    let (basis, h4, k4, q4) = fixtures()?;
    let k_pending_unbound = "attempt-pending-unbound";
    let k_pending_bound = "attempt-pending-bound-k4";
    let k_failed_bound = "attempt-failed-bound-k4";
    let k_legacy = "attempt-legacy-v1";
    let v2_json = canonicalize_jcs_string(&json!({
        "schemaVersion": "2.0",
        "basisKeySha256": basis,
        "dealId": DEAL_A,
        "attemptKey": k4,
        "bodyDigestSha256": h4,
        "state": "DRAFT",
        "documentVersion": 1,
        "invoiceId": DOC_P3,
        "cmdReceiptId": q4.to_string(),
        "idempotencyReplayed": false,
    }))?;
    let pending_bound_json = canonicalize_jcs_string(&json!({
        "dealId": DEAL_A,
        "basisKeySha256": basis,
    }))?;
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute(
        "INSERT INTO cmd_receipt(org_id,id,created_at,updated_at,command_type,idempotency_key,payload_sha256,status,status_code,result_json) VALUES(?1,?2,?3,?3,'sibling.deal.create_invoice',?4,'h','COMPLETED',201,?5)",
        aifina_store_sqlite::rusqlite::params![ORG_A, q4.to_string(), NOW, k4, v2_json],
    )?;
    tx.conn()?.execute(
        "INSERT INTO cmd_receipt(org_id,id,created_at,updated_at,command_type,idempotency_key,payload_sha256,status,status_code,result_json) VALUES(?1,?2,?3,?3,'sibling.deal.create_invoice',?4,'h','IN_PROGRESS',NULL,NULL)",
        aifina_store_sqlite::rusqlite::params![ORG_A, CommandReceiptId::generate().to_string(), NOW, k_pending_unbound],
    )?;
    tx.conn()?.execute(
        "INSERT INTO cmd_receipt(org_id,id,created_at,updated_at,command_type,idempotency_key,payload_sha256,status,status_code,result_json) VALUES(?1,?2,?3,?3,'sibling.deal.create_invoice',?4,'h','IN_PROGRESS',NULL,?5)",
        aifina_store_sqlite::rusqlite::params![ORG_A, CommandReceiptId::generate().to_string(), NOW, k_pending_bound, pending_bound_json],
    )?;
    tx.conn()?.execute(
        "INSERT INTO cmd_receipt(org_id,id,created_at,updated_at,command_type,idempotency_key,payload_sha256,status,status_code,result_json) VALUES(?1,?2,?3,?3,'sibling.deal.create_invoice',?4,'h','AMBIGUOUS',500,?5)",
        aifina_store_sqlite::rusqlite::params![ORG_A, CommandReceiptId::generate().to_string(), NOW, k_failed_bound, pending_bound_json],
    )?;
    tx.conn()?.execute(
        "INSERT INTO cmd_receipt(org_id,id,created_at,updated_at,command_type,idempotency_key,payload_sha256,status,status_code,result_json) VALUES(?1,?2,?3,?3,'sibling.deal.create_invoice',?4,'h','COMPLETED',201,?5)",
        aifina_store_sqlite::rusqlite::params![ORG_A, CommandReceiptId::generate().to_string(), NOW, k_legacy, r#"{"data":{"invoiceId":"doc_00000000000000000000000003"}}"#],
    )?;
    tx.commit()?;

    let app = build_router(Arc::new(state));
    let call = |deal: &str, key: &str, qs: &str, jti: &str| {
        let (tok, _) = sibling_test_token(NOW, NOW + 45, |c| {
            c["active_role_id"] = json!("role_chief_accountant");
            c["jti"] = json!(jti);
        });
        let path = crate::routes::sibling_deals::ATTEMPT_PATH
            .replace("{dealUuid}", deal)
            .replace("{attemptKey}", key);
        let uri = if qs.is_empty() {
            path
        } else {
            format!("{path}?{qs}")
        };
        let app = app.clone();
        async move {
            let req = Request::get(uri)
                .header("X-Sibling-Token", tok)
                .body(Body::empty())?;
            let resp = app.oneshot(req).await?;
            let status = resp.status().as_u16();
            let val: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 1 << 20).await?)?;
            Ok::<_, Box<dyn std::error::Error>>((status, val))
        }
    };

    let qs = format!("basisKeySha256={basis}&bodyDigestSha256={h4}");
    let (s, b) = call(DEAL_A, &k4, &qs, "c49b-1").await?;
    assert_eq!(s, 200, "{b}");
    assert_eq!(b["data"]["outcome"], json!("committed"));
    assert_eq!(b["data"]["invoiceId"], json!(DOC_P3));
    assert_eq!(b["data"]["cmdReceiptId"], json!(q4.to_string()));
    assert_eq!(b["data"]["retryAllowed"], json!(false));

    // Unbound IN_PROGRESS row (no stored dealId) MUST fail closed with hidden 404, never echoing caller D (C49B-B1).
    for (deal, jti) in [(DEAL_A, "c49b-2a"), (DEAL_B, "c49b-2b")] {
        let (s_u, b_u) = call(deal, k_pending_unbound, &qs, jti).await?;
        assert_eq!(s_u, 404, "unbound IN_PROGRESS for {deal}: {b_u}");
        assert_eq!(b_u["code"], json!("aifina.resource.not_found"));
        assert!(
            b_u["hint"]
                .as_str()
                .unwrap_or("")
                .contains("\"retryAllowed\":false")
        );
    }

    // Bound IN_PROGRESS row: owning DEAL_A sees 202 pending, spoofed DEAL_B gets hidden 404 (C49B-B1).
    let (s_pend, b_pend) = call(DEAL_A, k_pending_bound, &qs, "c49b-2c").await?;
    assert_eq!(s_pend, 202, "{b_pend}");
    assert_eq!(b_pend["data"]["outcome"], json!("pending"));
    assert_eq!(b_pend["data"]["retryAllowed"], json!(false));
    let (s_spoof_pend, b_spoof_pend) = call(DEAL_B, k_pending_bound, &qs, "c49b-2d").await?;
    assert_eq!(s_spoof_pend, 404, "{b_spoof_pend}");
    assert_eq!(b_spoof_pend["code"], json!("aifina.resource.not_found"));
    assert!(
        b_spoof_pend["hint"]
            .as_str()
            .unwrap_or("")
            .contains("\"retryAllowed\":false")
    );

    // Non-IN_PROGRESS non-COMPLETED row (FAILED): owning DEAL_A sees 202 unknown, spoofed DEAL_B gets 404.
    let (s_fail, b_fail) = call(DEAL_A, k_failed_bound, &qs, "c49b-2e").await?;
    assert_eq!(s_fail, 202, "{b_fail}");
    assert_eq!(b_fail["data"]["outcome"], json!("unknown"));
    assert_eq!(b_fail["data"]["retryAllowed"], json!(false));
    let (s_spoof_fail, b_spoof_fail) = call(DEAL_B, k_failed_bound, &qs, "c49b-2f").await?;
    assert_eq!(s_spoof_fail, 404, "{b_spoof_fail}");
    assert_eq!(b_spoof_fail["code"], json!("aifina.resource.not_found"));

    let (s_leg, b_leg) = call(DEAL_A, k_legacy, &qs, "c49b-3").await?;
    assert_eq!(s_leg, 503, "{b_leg}");
    assert!(
        b_leg["hint"]
            .as_str()
            .unwrap_or("")
            .contains("\"retryAllowed\":false")
    );

    let (s_miss, b_miss) = call(DEAL_A, "no-such-key", &qs, "c49b-4").await?;
    assert_eq!(s_miss, 404, "{b_miss}");
    assert!(
        b_miss["hint"]
            .as_str()
            .unwrap_or("")
            .contains("\"retryAllowed\":false")
    );

    let (s_bad_deal, b_bad_deal) = call(DEAL_B, &k4, &qs, "c49b-5").await?;
    assert_eq!(s_bad_deal, 404, "{b_bad_deal}");
    assert!(!b_bad_deal.to_string().contains(DOC_P3));

    // Also verify wrong h4 through HTTP returns 409 conflict without leaking doc_id/receipt.
    let bad_h4 = jcs_sha256_hex(&json!({"gross": {"minor": "33550", "currency": "RUB"}}))?;
    let (s_bad_h4, b_bad_h4) = call(
        DEAL_A,
        &k4,
        &format!("basisKeySha256={basis}&bodyDigestSha256={bad_h4}"),
        "c49b-6",
    )
    .await?;
    assert_eq!(s_bad_h4, 409, "{b_bad_h4}");
    assert_eq!(b_bad_h4["code"], json!("aifina.sibling.attempt_conflict"));
    assert!(
        b_bad_h4["hint"]
            .as_str()
            .unwrap_or("")
            .contains("\"retryAllowed\":false")
    );
    Ok(())
}
