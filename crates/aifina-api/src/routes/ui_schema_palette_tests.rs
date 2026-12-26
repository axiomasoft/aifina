//! HTTP boundary tests for `POST /api/v1/ui/command-palette/search` (`L76d`, `Z242`, `Z243`).
use super::*;
use crate::router::ApiConfig;
use aifina_authz::{PersonaId, UserRoleAssignment};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use aifina_ports::{BoxFuture, QueryPage, QueryRequest, SemanticQuery};
use axum::body::to_bytes;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use tokio_util::sync::CancellationToken;

const DOC_181: &str = "doc_01J00000000000000000000181";
const DOC_182: &str = "doc_01J00000000000000000000182";
const DOC_183: &str = "doc_01J00000000000000000000183";
const DOC_184: &str = "doc_01J00000000000000000000184";
const EXPIRY_T: i64 = 1_766_000_100;

/// Labeled same-version (`aifina.search/v1`) query stub matching `L76b`.
struct LabeledApiTargetsStub {
    calls: Mutex<Vec<String>>,
    expire_mid_flight: AtomicBool,
    clock_target: Mutex<Option<Arc<ApiState>>>,
}

impl LabeledApiTargetsStub {
    fn new() -> Self {
        Self {
            calls: Mutex::default(),
            expire_mid_flight: AtomicBool::new(false),
            clock_target: Mutex::default(),
        }
    }

    fn bind_clock(&self, state: Arc<ApiState>) {
        if let Ok(mut g) = self.clock_target.lock() {
            *g = Some(state);
        }
    }

    fn call_count(&self) -> usize {
        self.calls.lock().map_or(0, |v| v.len())
    }
}

impl SemanticQuery for LabeledApiTargetsStub {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        req: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            if let Ok(mut g) = self.calls.lock() {
                g.push(req.view_key.clone());
            }
            if req.view_key == "docs.workbench.search" {
                return Ok(QueryPage {
                    data: json!({"items":[{"id": DOC_184, "label": "УПД №184"}]}),
                    next_cursor: None,
                });
            }
            if self.expire_mid_flight.swap(false, Ordering::SeqCst)
                && let Ok(g) = self.clock_target.lock()
                && let Some(st) = g.as_ref()
            {
                st.set_clock_override_epoch_secs(Some(EXPIRY_T));
            }
            // Match live `aifina_store_sqlite::adapters::tax::query` contract: JSON payload lives in `filters["id"]`.
            let raw_id = req.filters["id"]
                .as_str()
                .expect("filters[\"id\"] must carry serialized TargetSearchRequest JSON");
            let parsed_req: Value =
                serde_json::from_str(raw_id).expect("filters[\"id\"] must be valid JSON");
            assert_eq!(parsed_req["schemaVersion"], SEARCH_SCHEMA_V1);
            let q = parsed_req["query"]
                .as_str()
                .unwrap_or_default()
                .to_lowercase();
            let cur = parsed_req.get("cursor").and_then(Value::as_str);
            let (items, next_cur) = if q.contains("кедр") && cur.is_none() {
                (
                    json!([
                        {"kind":"document","key":DOC_181,"label":"181 · Поставка · Кедр","version":1,"role":ctx.active_role_id,"routeKey":"primary_docs"},
                        {"kind":"document","key":DOC_182,"label":"182 · Поставка · Кедр","version":1,"role":ctx.active_role_id,"routeKey":"primary_docs"},
                        {"kind":"document","key":DOC_183,"label":"183 · Поставка · Кедр","version":2,"role":ctx.active_role_id,"routeKey":"primary_docs"}
                    ]),
                    Some("doc_cur_183".to_owned()),
                )
            } else if (q.contains("кедр") && cur == Some("doc_cur_183"))
                || q.contains("184")
                || q.contains("поставка")
            {
                (
                    json!([
                        {"kind":"document","key":DOC_184,"label":"184 · Поставка · Кедр","version":1,"role":ctx.active_role_id,"routeKey":"primary_docs"}
                    ]),
                    None,
                )
            } else {
                (json!([]), None)
            };
            let status = if items.as_array().is_some_and(Vec::is_empty) {
                "empty"
            } else {
                "ok"
            };
            Ok(QueryPage {
                data: json!({
                    "schemaVersion": SEARCH_SCHEMA_V1,
                    "status": status,
                    "items": items,
                    "nextCursor": next_cur,
                    "scope": {
                        "orgId": ctx.org_id.as_str(),
                        "role": ctx.active_role_id,
                        "permissionsVersion": format!("p{}", ctx.policy_epoch),
                        "directionScope": ctx.visible_direction_ids,
                        "snapshotEpoch": ctx.policy_epoch
                    }
                }),
                next_cursor: next_cur,
            })
        })
    }
}

fn setup_state(
    org: OrgId,
    actor: ActorId,
    persona: PersonaId,
    valid_to: Option<i64>,
    now: i64,
) -> (Arc<ApiState>, Arc<LabeledApiTargetsStub>) {
    let stub = Arc::new(LabeledApiTargetsStub::new());
    let mut state = ApiState::new(ApiConfig::default(), CancellationToken::new());
    state.semantic_query = stub.clone();
    state.set_clock_override_epoch_secs(Some(now));
    state
        .authz
        .with_lock(|authz| {
            authz.registry.grant_role_to_user(
                UserRoleAssignment {
                    id: "asgn_test".into(),
                    org_id: org,
                    user_id: actor.to_string(),
                    role_id: persona.builtin_role_key().into(),
                    valid_from_secs: now - 10,
                    valid_to_secs: valid_to,
                    granted_by: "owner".into(),
                    grant_reason: "palette_test".into(),
                },
                |_| Ok(()),
            )?;
            Ok(())
        })
        .expect("grant role");
    let arc = Arc::new(state);
    stub.bind_clock(arc.clone());
    (arc, stub)
}

fn req_ctx(org: OrgId, actor: ActorId, role: &str, body: Value) -> PipelineRequestContext {
    let tenant_ctx = TenantCtx {
        tenant_id: TenantId::from_parts(1, 0, 1),
        org_id: org,
        actor_id: actor,
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 4),
        active_role_id: role.to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::from_parts(1, 0, 5),
        visible_direction_ids: "dir_01J00000000000000000000001".to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    PipelineRequestContext {
        rls_prologue: crate::middleware::pdp_and_rls_prologue::build_validated_8guc_prologue(
            &tenant_ctx,
            false,
            1,
        )
        .expect("prologue"),
        tenant_ctx,
        parsed_body: body,
        traceparent: "00-00000000000000000000000000000001-0000000000000001-01".into(),
        idempotency_claim: None,
        human_actor_proof: None,
        held_shared_pod_permit: false,
        partner_binding: None,
        partner_context: None,
        distributed_epochs: None,
    }
}

async fn call_palette(state: Arc<ApiState>, ctx: PipelineRequestContext) -> (u16, Value, String) {
    let resp = palette(State(state), Extension(ctx)).await;
    let status = resp.status().as_u16();
    let bytes = to_bytes(resp.into_body(), 64 * 1024).await.expect("body");
    let raw = String::from_utf8(bytes.to_vec()).expect("utf8");
    let parsed: Value = serde_json::from_str(&raw).expect("json");
    (status, parsed, raw)
}

#[tokio::test]
async fn http_palette_z242_three_lookups_osv_and_legacy_compatibility() {
    let org = OrgId::from_parts(1, 0, 2);
    let actor = ActorId::from_parts(1, 0, 3);
    let (state, stub) = setup_state(
        org.clone(),
        actor.clone(),
        PersonaId::ChiefAccountant,
        Some(EXPIRY_T),
        EXPIRY_T - 50,
    );

    // Three lookups for #184 with pagination on "Кедр".
    let mut keys = Vec::new();
    for term in ["184", "Поставка", "Кедр"] {
        let mut cursor = Value::Null;
        let mut found = Vec::new();
        loop {
            let (st, body, _) = call_palette(
                state.clone(),
                req_ctx(
                    org.clone(),
                    actor.clone(),
                    "chief_accountant",
                    json!({
                        "schemaVersion": SEARCH_SCHEMA_V1,
                        "query": term,
                        "kinds": ["document"],
                        "limit": 3,
                        "cursor": cursor
                    }),
                ),
            )
            .await;
            assert_eq!(st, 200);
            for hidden in ["total", "totalCount", "hiddenCount", "matchCount"] {
                assert!(body.get(hidden).is_none());
            }
            for item in body["items"].as_array().expect("items") {
                found.push(item["key"].as_str().expect("key").to_owned());
            }
            cursor = body["nextCursor"].clone();
            if cursor.is_null() {
                break;
            }
        }
        if term == "Кедр" {
            assert_eq!(found, vec![DOC_181, DOC_182, DOC_183, DOC_184]);
        }
        keys.push(found.last().cloned().expect("last key"));
    }
    assert_eq!(keys, vec![DOC_184, DOC_184, DOC_184]);

    // "оборотка" command never hits document store.
    let before = stub.call_count();
    let (st, body, _) = call_palette(
        state.clone(),
        req_ctx(
            org.clone(),
            actor.clone(),
            "chief_accountant",
            json!({
                "schemaVersion": SEARCH_SCHEMA_V1,
                "query": "оборотка",
                "kinds": ["command"],
                "limit": 3
            }),
        ),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(stub.call_count(), before);
    assert_eq!(body["items"][0]["key"], "cmd_open_osv_rsbu");
    assert_eq!(body["items"][0]["screenId"], "analytics.osv_rsbu");

    // Legacy request without schemaVersion keeps old shape.
    let (st, legacy, _) = call_palette(
        state,
        req_ctx(org, actor, "chief_accountant", json!({"query": "184"})),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(legacy["items"][0]["id"], DOC_184);
}

#[tokio::test]
async fn http_palette_z243_midflight_expiry_foreign_cursor_and_no_query_leak() {
    let org_a = OrgId::from_parts(1, 0, 2);
    let org_b = OrgId::from_parts(1, 0, 3);
    let actor = ActorId::from_parts(1, 0, 3);
    let (state, stub) = setup_state(
        org_a.clone(),
        actor.clone(),
        PersonaId::ChiefAccountant,
        Some(EXPIRY_T),
        EXPIRY_T - 10,
    );

    // Get a valid cursor in org A before expiry.
    let (st, page1, _) = call_palette(
        state.clone(),
        req_ctx(
            org_a.clone(),
            actor.clone(),
            "chief_accountant",
            json!({
                "schemaVersion": SEARCH_SCHEMA_V1,
                "query": "Кедр",
                "kinds": ["document"],
                "limit": 3
            }),
        ),
    )
    .await;
    assert_eq!(st, 200);
    let cur_a = page1["nextCursor"].as_str().expect("cursor").to_owned();

    // Foreign cursor replay in org B returns 409 without items.
    state
        .authz
        .with_lock(|authz| {
            authz.registry.grant_role_to_user(
                UserRoleAssignment {
                    id: "asgn_b".into(),
                    org_id: org_b.clone(),
                    user_id: actor.to_string(),
                    role_id: PersonaId::ChiefAccountant.builtin_role_key().into(),
                    valid_from_secs: EXPIRY_T - 20,
                    valid_to_secs: Some(EXPIRY_T),
                    granted_by: "owner".into(),
                    grant_reason: "palette_test".into(),
                },
                |_| Ok(()),
            )?;
            Ok(())
        })
        .expect("grant B");
    let (st, err_b, _) = call_palette(
        state.clone(),
        req_ctx(
            org_b,
            actor.clone(),
            "chief_accountant",
            json!({
                "schemaVersion": SEARCH_SCHEMA_V1,
                "query": "Кедр",
                "kinds": ["document"],
                "limit": 3,
                "cursor": cur_a
            }),
        ),
    )
    .await;
    assert_eq!(st, 409);
    assert_eq!(err_b["code"], "aifina.search.cursor_scope_mismatch");
    assert!(err_b.get("items").is_none());

    // Unsupported version, missing query, and client-injected role reject with 422 and never echo query text.
    let secret_query = "СекретныйТекстЗапроса9876";
    for bad_body in [
        json!({"schemaVersion": "aifina.search/v99", "query": secret_query}),
        json!({"schemaVersion": SEARCH_SCHEMA_V1, "query": secret_query, "role": "instance_admin"}),
        json!({"schemaVersion": SEARCH_SCHEMA_V1, "query": secret_query, "kinds": ["secret_blob"]}),
        json!({}),
    ] {
        let (st, _, raw) = call_palette(
            state.clone(),
            req_ctx(org_a.clone(), actor.clone(), "chief_accountant", bad_body),
        )
        .await;
        assert_eq!(st, 422);
        assert!(
            !raw.contains(secret_query),
            "diagnostic leaked query text: {raw}"
        );
    }

    // Object permission denial inside active org A (`owner` lacks `doc.primary.read`).
    state
        .authz
        .with_lock(|authz| {
            authz.registry.grant_role_to_user(
                UserRoleAssignment {
                    id: "asgn_owner_a".into(),
                    org_id: org_a.clone(),
                    user_id: actor.to_string(),
                    role_id: PersonaId::Owner.builtin_role_key().into(),
                    valid_from_secs: EXPIRY_T - 20,
                    valid_to_secs: Some(EXPIRY_T),
                    granted_by: "owner".into(),
                    grant_reason: "palette_test".into(),
                },
                |_| Ok(()),
            )?;
            Ok(())
        })
        .expect("grant owner A");
    let (st, owner_err, raw) = call_palette(
        state.clone(),
        req_ctx(
            org_a.clone(),
            actor.clone(),
            "owner",
            json!({
                "schemaVersion": SEARCH_SCHEMA_V1,
                "query": secret_query,
                "kinds": ["document"],
                "limit": 3
            }),
        ),
    )
    .await;
    assert_eq!(st, 403);
    assert!(owner_err.get("items").is_none());
    assert!(
        !raw.contains(secret_query),
        "owner 403 diagnostic leaked query text: {raw}"
    );

    // Continuation denial inside active org A when query text changes.
    let (st, q_mismatch, raw) = call_palette(
        state.clone(),
        req_ctx(
            org_a.clone(),
            actor.clone(),
            "chief_accountant",
            json!({
                "schemaVersion": SEARCH_SCHEMA_V1,
                "query": secret_query,
                "kinds": ["document"],
                "limit": 3,
                "cursor": cur_a
            }),
        ),
    )
    .await;
    assert_eq!(st, 409);
    assert_eq!(q_mismatch["code"], "aifina.search.cursor_scope_mismatch");
    assert!(q_mismatch.get("items").is_none());
    assert!(
        !raw.contains(secret_query),
        "409 diagnostic leaked query text: {raw}"
    );

    // Continuation denial inside active org A after rules_version bump (revoke + re-grant).
    state
        .authz
        .with_lock(|authz| {
            let _ = authz.registry.revoke_user_role(
                &org_a,
                actor.as_str(),
                PersonaId::ChiefAccountant.builtin_role_key(),
            );
            authz.registry.grant_role_to_user(
                UserRoleAssignment {
                    id: "asgn_regrant_a".into(),
                    org_id: org_a.clone(),
                    user_id: actor.to_string(),
                    role_id: PersonaId::ChiefAccountant.builtin_role_key().into(),
                    valid_from_secs: EXPIRY_T - 20,
                    valid_to_secs: Some(EXPIRY_T),
                    granted_by: "owner".into(),
                    grant_reason: "palette_test_regrant".into(),
                },
                |_| Ok(()),
            )?;
            Ok(())
        })
        .expect("regrant chief A");
    let (st, epoch_mismatch, _) = call_palette(
        state.clone(),
        req_ctx(
            org_a.clone(),
            actor.clone(),
            "chief_accountant",
            json!({
                "schemaVersion": SEARCH_SCHEMA_V1,
                "query": "Кедр",
                "kinds": ["document"],
                "limit": 3,
                "cursor": cur_a
            }),
        ),
    )
    .await;
    assert_eq!(st, 409);
    assert_eq!(
        epoch_mismatch["code"],
        "aifina.search.cursor_scope_mismatch"
    );
    assert!(epoch_mismatch.get("items").is_none());

    // Delayed request crossing expiry boundary T must fail with 403 before returning items.
    stub.expire_mid_flight.store(true, Ordering::SeqCst);
    let (st, expired_err, raw) = call_palette(
        state,
        req_ctx(
            org_a,
            actor,
            "chief_accountant",
            json!({
                "schemaVersion": SEARCH_SCHEMA_V1,
                "query": secret_query,
                "kinds": ["document"],
                "limit": 3
            }),
        ),
    )
    .await;
    assert_eq!(st, 403);
    assert_eq!(expired_err["code"], "aifina.auth.permission_denied");
    assert!(expired_err.get("items").is_none());
    assert!(
        !raw.contains(secret_query),
        "403 diagnostic leaked query text: {raw}"
    );
}

#[tokio::test]
async fn ui_shell_emits_authoritative_permissions_version_server_time_and_valid_to() {
    let org = OrgId::from_parts(1, 0, 2);
    let actor = ActorId::from_parts(1, 0, 3);
    let now = EXPIRY_T - 45;
    let (state, _) = setup_state(
        org.clone(),
        actor.clone(),
        PersonaId::ChiefAccountant,
        Some(EXPIRY_T),
        now,
    );
    let expected_ver = state
        .authz
        .with_lock(|s| Ok(format!("p{}", s.registry.rules_version(&org))))
        .expect("rules_version");

    let resp = shell(
        State(state),
        Extension(req_ctx(org, actor, "chief_accountant", json!({}))),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), 64 * 1024).await.expect("body");
    let body: Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(body["active"]["role"], "chief_accountant");
    assert_eq!(body["permissionsVersion"], expected_ver);
    assert_eq!(body["serverTimeSecs"], now);
    assert_eq!(body["validToSecs"], EXPIRY_T);
}
