//! Targeted tests for `mcp::tool_execution::report` on `aifina_skd_close_run_month_checks_36`
//! covering live disclosure narrowing (`visible_direction_ids`, `read_sensitive`), mid-flight
//! `rules_version` changes, role revocation, and idempotent replay isolation across epochs.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ledger::domain::month_close::{
    finding_ref::{FindingScope, build_ledger_finding_ref},
    precheck::PrecheckSeverity,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_store_sqlite::adapters::agent_events::{Evidence, LOOKUP, RECORD};
use serde_json::{Value, json};

use super::{
    McpServices,
    tool_execution::{CHECKS, report},
};
use crate::router::{ApiConfig, ApiState};

type Hook = Box<dyn FnOnce() + Send>;

struct TestStore {
    events: Mutex<HashMap<String, Value>>,
    findings_payload: Mutex<Value>,
    on_findings: Mutex<Option<Hook>>,
    findings_calls: AtomicU64,
    evidence_records: AtomicU64,
    metering_opens: AtomicU64,
}

impl TestStore {
    fn new(payload: Value) -> Self {
        Self {
            events: Mutex::new(HashMap::new()),
            findings_payload: Mutex::new(payload),
            on_findings: Mutex::new(None),
            findings_calls: AtomicU64::new(0),
            evidence_records: AtomicU64::new(0),
            metering_opens: AtomicU64::new(0),
        }
    }

    fn set_on_findings(&self, hook: impl FnOnce() + Send + 'static) {
        *self.on_findings.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
    }
}

struct TestQuery(Arc<TestStore>);

impl SemanticQuery for TestQuery {
    fn execute<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        let store = self.0.clone();
        Box::pin(async move {
            match query.view_key.as_str() {
                LOOKUP => {
                    let key = query.filters["event"].as_str().unwrap_or("");
                    let ev = store
                        .events
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(key)
                        .cloned();
                    Ok(QueryPage {
                        data: json!({
                            "currency": "RUB",
                            "event": ev,
                            "window": Value::Null,
                        }),
                        next_cursor: None,
                    })
                }
                "analytics.month_close_findings" => {
                    store.findings_calls.fetch_add(1, Ordering::AcqRel);
                    let hook = store
                        .on_findings
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    if let Some(h) = hook {
                        h();
                    }
                    let data = store
                        .findings_payload
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    Ok(QueryPage {
                        data,
                        next_cursor: None,
                    })
                }
                other => Err(ProblemDetails::from_code(
                    "aifina.query.unknown_view",
                    format!("unexpected view {other}"),
                )
                .with_status(404)),
            }
        })
    }
}

struct TestBus(Arc<TestStore>);

impl CommandBus for TestBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        let store = self.0.clone();
        Box::pin(async move {
            if cmd.command_key == RECORD {
                let (id, raw_result, raw_meta) = Evidence::current(|ev| {
                    (ev.id.clone(), ev.result.clone(), ev.metadata.clone())
                })?;
                let result: Value = serde_json::from_str(&raw_result).map_err(|e| {
                    ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                })?;
                let metadata: Value = serde_json::from_str(&raw_meta).map_err(|e| {
                    ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                })?;
                store
                    .events
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(
                        cmd.idempotency_key,
                        json!({"result": result, "metadata": metadata}),
                    );
                store.evidence_records.fetch_add(1, Ordering::AcqRel);
                Ok(CommandReceipt {
                    cmd_receipt_id: CommandReceiptId::generate(),
                    status_code: 201,
                    data: json!({"aggregateId": id, "toolResult": result}),
                    idempotency_replayed: false,
                })
            } else {
                store.metering_opens.fetch_add(1, Ordering::AcqRel);
                Ok(CommandReceipt {
                    cmd_receipt_id: CommandReceiptId::generate(),
                    status_code: 201,
                    data: cmd.payload,
                    idempotency_replayed: false,
                })
            }
        })
    }
}

fn findings_payload(org_id: &OrgId) -> Value {
    let sc = FindingScope {
        org_id: org_id.as_str(),
        book_code: "RSBU",
        posting_period: "2026-12",
        check_version: "chk-v1",
    };
    let mc01 = serde_json::to_value(
        build_ledger_finding_ref(&sc, "MC-01", PrecheckSeverity::Blocking, "C", true)
            .expect("mc01 ref"),
    )
    .expect("json");
    let mc21 = serde_json::to_value(
        build_ledger_finding_ref(&sc, "MC-21", PrecheckSeverity::Blocking, "fbg_1", true)
            .expect("mc21 ref"),
    )
    .expect("json");
    json!({
        "postingPeriod": "2026-12",
        "checksEvaluated": 36,
        "passed": false,
        "fixCommand": "ledger.month_close.run",
        "rows": [{
            "rule_code": "MC-02",
            "severity": "BLOCKING",
            "object_ref": "C",
            "fixCommand": "ledger.entry.post",
            "finding_ref": mc01,
        }],
        "unmappedLedgerBlockers": [{
            "rule_code": "MC-21",
            "severity": "BLOCKING",
            "object_ref": "fbg_1",
            "finding_ref": mc21,
        }],
    })
}

fn setup_host(persona: PersonaId) -> (ApiState, Arc<TestStore>, TenantCtx) {
    let org_id = OrgId::generate();
    let actor_id = ActorId::generate();
    let ctx = TenantCtx {
        tenant_id: TenantId::generate(),
        org_id: org_id.clone(),
        actor_id: actor_id.clone(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: persona.as_str().to_owned(),
        policy_epoch: 7,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let store = Arc::new(TestStore::new(findings_payload(&org_id)));
    let mut state = ApiState::new(
        ApiConfig::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    state.command_bus = Arc::new(TestBus(store.clone()));
    state.semantic_query = Arc::new(TestQuery(store.clone()));
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "grant-checks-1".into(),
                org_id,
                user_id: actor_id.to_string(),
                role_id: persona.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "j02c test".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .expect("grant role");
    (state, store, ctx)
}

#[tokio::test]
async fn checks_report_refuses_mid_flight_direction_narrowing_and_rules_version_bump() {
    let now = 1_800_000_000;
    let params = json!({"arguments": {"period": "2026-12"}});

    // 1. Mid-flight narrowing of visible_direction_ids from "*" to "dir_01" must return 403
    //    without committing tool evidence.
    let (state, store, ctx) = setup_host(PersonaId::ChiefAccountant);
    let authz_hook = state.authz.clone();
    let org_key = ctx.org_id.as_str().to_owned();
    let actor_key = ctx.actor_id.to_string();
    store.set_on_findings(move || {
        authz_hook
            .with_lock(|st| {
                st.direction_scopes
                    .insert((org_key, actor_key), vec!["dir_01".to_owned()]);
                Ok(())
            })
            .expect("narrow direction scope");
    });
    let host = McpServices::from_state(&state);
    let err = report(&host, &ctx, CHECKS, &params, &json!(1), Some("k-dir"), now)
        .await
        .expect_err("narrowed direction scope must be rejected");
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "aifina.auth.permission_denied")
    );
    assert_eq!(store.findings_calls.load(Ordering::Acquire), 1);
    assert_eq!(store.evidence_records.load(Ordering::Acquire), 0);

    // 2. Mid-flight rules_version bump (granting another role) must also return 403
    //    without committing tool evidence.
    let (state2, store2, ctx2) = setup_host(PersonaId::ChiefAccountant);
    let authz_hook2 = state2.authz.clone();
    let org2 = ctx2.org_id.clone();
    let other_actor = ActorId::generate();
    store2.set_on_findings(move || {
        authz_hook2
            .grant_role(
                UserRoleAssignment {
                    id: "grant-bump".into(),
                    org_id: org2,
                    user_id: other_actor.to_string(),
                    role_id: PersonaId::Cfo.builtin_role_key().into(),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "owner".into(),
                    grant_reason: "bump rules_version".into(),
                },
                SodGovernanceMode::SoloFasttrack,
            )
            .expect("bump rules_version");
    });
    let host2 = McpServices::from_state(&state2);
    let err2 = report(&host2, &ctx2, CHECKS, &params, &json!(2), Some("k-rv"), now)
        .await
        .expect_err("mid-flight rules_version bump must be rejected");
    assert_eq!(
        (err2.status, err2.code.as_str()),
        (403, "aifina.auth.permission_denied")
    );
    assert_eq!(store2.evidence_records.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn checks_report_enforces_scope_and_bypasses_stale_cache_after_permission_change() {
    let now = 1_800_000_000;
    let params = json!({"arguments": {"period": "2026-12"}});
    let (state, store, ctx) = setup_host(PersonaId::ChiefAccountant);
    let host = McpServices::from_state(&state);

    // 1. Initial call succeeds, strips mutating keys, and marks read-only responseScope.
    let res1 = report(&host, &ctx, CHECKS, &params, &json!(1), Some("k-same"), now)
        .await
        .expect("initial checks call");
    assert_eq!(res1["isError"], json!(false));
    let body: Value =
        serde_json::from_str(res1["content"][0]["text"].as_str().expect("text")).expect("json");
    assert!(body.get("fixCommand").is_none());
    assert!(body["rows"][0].get("fixCommand").is_none());
    assert_eq!(body["rows"][0]["readOnly"], json!(true));
    assert_eq!(body["rows"][0]["originConfirmed"], json!(true));
    assert_eq!(body["rows"][0]["autoFixAllowed"], json!(false));
    assert_eq!(body["unmappedLedgerBlockers"][0]["rule_code"], "MC-21");
    assert_eq!(body["responseScope"]["orgId"], ctx.org_id.as_str());
    assert_eq!(body["responseScope"]["readOnly"], json!(true));
    assert_eq!(store.findings_calls.load(Ordering::Acquire), 1);
    assert_eq!(store.evidence_records.load(Ordering::Acquire), 1);

    // 2. Identical replay in same scope returns stored result without re-querying.
    let res_replay = report(&host, &ctx, CHECKS, &params, &json!(1), Some("k-same"), now)
        .await
        .expect("replay checks call");
    assert_eq!(res_replay, res1);
    assert_eq!(store.findings_calls.load(Ordering::Acquire), 1);
    assert_eq!(store.evidence_records.load(Ordering::Acquire), 1);

    // 3. Narrowing read_sensitive=false on the caller context with the SAME idempotency key
    //    fails closed with 403 before metering or querying (never returns cached result).
    let mut no_sens_ctx = ctx.clone();
    no_sens_ctx.read_sensitive = false;
    let err_sens = report(
        &host,
        &no_sens_ctx,
        CHECKS,
        &params,
        &json!(1),
        Some("k-same"),
        now,
    )
    .await
    .expect_err("read_sensitive=false must fail closed");
    assert_eq!(
        (err_sens.status, err_sens.code.as_str()),
        (403, "aifina.auth.permission_denied")
    );
    assert_eq!(store.findings_calls.load(Ordering::Acquire), 1);
    assert_eq!(store.metering_opens.load(Ordering::Acquire), 1);

    // 4. Epoch change (p7 -> p8) with same idempotency key bypasses the p7 cache entry.
    let mut p8_ctx = ctx.clone();
    p8_ctx.policy_epoch = 8;
    let res_p8 = report(
        &host,
        &p8_ctx,
        CHECKS,
        &params,
        &json!(1),
        Some("k-same"),
        now,
    )
    .await
    .expect("p8 authorized checks call");
    assert_eq!(res_p8["isError"], json!(false));
    assert_eq!(store.findings_calls.load(Ordering::Acquire), 2);
    assert_eq!(store.evidence_records.load(Ordering::Acquire), 2);

    // 5. Narrowing direction_scope in AuthzRuntime between calls refuses the same key with 403
    //    and records zero additional metering/evidence effects.
    state
        .authz
        .with_lock(|st| {
            st.direction_scopes.insert(
                (ctx.org_id.as_str().to_owned(), ctx.actor_id.to_string()),
                vec!["dir_01".to_owned()],
            );
            Ok(())
        })
        .expect("narrow scope");
    let err_dir = report(
        &host,
        &p8_ctx,
        CHECKS,
        &params,
        &json!(1),
        Some("k-same"),
        now,
    )
    .await
    .expect_err("narrowed direction scope must be rejected before cache replay");
    assert_eq!(
        (err_dir.status, err_dir.code.as_str()),
        (403, "aifina.auth.permission_denied")
    );
    assert_eq!(store.findings_calls.load(Ordering::Acquire), 2);
    assert_eq!(store.evidence_records.load(Ordering::Acquire), 2);

    // 6. Restore direction_scope to "*" and revoke the role: ledger.entry.read is denied via
    //    report_context with 403 and zero additional query/evidence effects.
    state
        .authz
        .with_lock(|st| {
            st.direction_scopes
                .remove(&(ctx.org_id.as_str().to_owned(), ctx.actor_id.to_string()));
            st.registry.revoke_user_role(
                &ctx.org_id,
                ctx.actor_id.as_str(),
                PersonaId::ChiefAccountant.builtin_role_key(),
            );
            Ok(())
        })
        .expect("revoke role");
    let err_revoked = report(
        &host,
        &p8_ctx,
        CHECKS,
        &params,
        &json!(1),
        Some("k-same"),
        now,
    )
    .await
    .expect_err("revoked role must be denied");
    assert_eq!(err_revoked.status, 403);
    assert_eq!(store.findings_calls.load(Ordering::Acquire), 2);
    assert_eq!(store.evidence_records.load(Ordering::Acquire), 2);
}
