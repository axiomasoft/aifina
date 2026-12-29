//! Boundary tests for versioned (`aifina.search/v1`) palette search (`L76c`, `Z242`, `Z243`).
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, OrgId, ProblemDetails, SessionId,
    TenantCtx, TenantId,
};
use aifina_ports::{BoxFuture, QueryPage, QueryRequest, SemanticQuery};
use aifina_studio::{
    adapters::{
        palette_search::{
            CommandDescriptor, PaletteSearchSession, SEARCH_SCHEMA_V1, SearchHostState,
            SearchItemKind, SearchRequestV1, TARGETS_VIEW_KEY, resolve_search_v1,
        },
        persona::resolve,
    },
    ui_plugin_l1::{ModuleEpochStatus, PlgModuleEpoch},
};
use serde_json::{Value, json};
use std::sync::Mutex;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const DOC_181: &str = "doc_01J00000000000000000000181";
const DOC_182: &str = "doc_01J00000000000000000000182";
const DOC_183: &str = "doc_01J00000000000000000000183";
const DOC_184: &str = "doc_01J00000000000000000000184";

fn ctx_for(org_num: u64, role: &str, policy_epoch: u64, dirs: &str) -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::from_parts(1, 0, 1),
        org_id: OrgId::from_parts(1, 0, org_num),
        actor_id: ActorId::from_parts(1, 0, 3),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 4),
        active_role_id: role.to_owned(),
        policy_epoch,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::from_parts(1, 0, 5),
        visible_direction_ids: dirs.to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

/// Labeled same-version (`aifina.search/v1`) stub of `docs.workbench.targets` matching `L76b`.
struct LabeledTargetsStub {
    calls: Mutex<Vec<(String, Value)>>,
}

impl SemanticQuery for LabeledTargetsStub {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        req: QueryRequest,
    ) -> BoxFuture<'a, std::result::Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((req.view_key.clone(), req.filters.clone()));
            if req.view_key == "docs.workbench.search" {
                return Ok(QueryPage {
                    data: json!({"items":[{"id": DOC_184, "label": "УПД №184"}]}),
                    next_cursor: None,
                });
            }
            assert_eq!(req.view_key, TARGETS_VIEW_KEY);
            // Match live `aifina_store_sqlite::adapters::tax::query` contract: JSON payload lives in `filters["id"]`.
            let raw_id = req.filters["id"].as_str().ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "filters[\"id\"] must carry serialized TargetSearchRequest JSON",
                )
            })?;
            let parsed_req: Value = serde_json::from_str(raw_id).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("filters[\"id\"] must be valid JSON: {e}"),
                )
            })?;
            assert_eq!(parsed_req["schemaVersion"], SEARCH_SCHEMA_V1);
            let q = parsed_req["query"]
                .as_str()
                .unwrap_or_default()
                .to_lowercase();
            let cur = parsed_req.get("cursor").and_then(Value::as_str);
            let is_org_a = ctx.org_id == OrgId::from_parts(1, 0, 2);
            if !is_org_a {
                return Ok(QueryPage {
                    data: json!({
                        "schemaVersion": SEARCH_SCHEMA_V1,
                        "status": "ok",
                        "items": [{
                            "kind": "document",
                            "key": "doc_01J00000000000000000000999",
                            "label": "УПД №184 · Поставка (Б)",
                            "version": 1,
                            "role": ctx.active_role_id,
                            "routeKey": "primary_docs"
                        }],
                        "nextCursor": null,
                        "scope": {
                            "orgId": ctx.org_id.as_str(),
                            "role": ctx.active_role_id,
                            "permissionsVersion": format!("p{}", ctx.policy_epoch),
                            "directionScope": ctx.visible_direction_ids,
                            "snapshotEpoch": ctx.policy_epoch
                        }
                    }),
                    next_cursor: None,
                });
            }
            let (items, next_cur) = if q.contains("кедр") && cur.is_none() {
                (
                    json!([
                        {"kind":"document","key":DOC_181,"label":"181 · Поставка · Кедр","version":1,"role":"chief_accountant","routeKey":"primary_docs"},
                        {"kind":"document","key":DOC_182,"label":"182 · Поставка · Кедр","version":1,"role":"chief_accountant","routeKey":"primary_docs"},
                        {"kind":"document","key":DOC_183,"label":"183 · Поставка · Кедр","version":2,"role":"chief_accountant","routeKey":"primary_docs"}
                    ]),
                    Some("doc_cur_183".to_owned()),
                )
            } else if (q.contains("кедр") && cur == Some("doc_cur_183"))
                || q.contains("184")
                || q.contains("поставка")
            {
                (
                    json!([
                        {"kind":"document","key":DOC_184,"label":"184 · Поставка · Кедр","version":1,"role":"chief_accountant","routeKey":"primary_docs"}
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

impl LabeledTargetsStub {
    fn new() -> Self {
        Self {
            calls: Mutex::default(),
        }
    }
    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

fn req(
    query: &str,
    kinds: Option<Vec<&str>>,
    limit: Option<usize>,
    cursor: Option<String>,
) -> SearchRequestV1 {
    SearchRequestV1 {
        schema_version: SEARCH_SCHEMA_V1.to_owned(),
        query: query.to_owned(),
        kinds: kinds.map(|v| v.into_iter().map(str::to_owned).collect()),
        limit,
        cursor,
        statuses: None,
        doc_kinds: None,
        fields: None,
    }
}

#[tokio::test]
async fn z242_three_lookups_pagination_osv_command_and_no_hidden_counts() -> Result {
    let stub = LabeledTargetsStub::new();
    let ctx_a = ctx_for(2, "chief_accountant", 7, "dir_A");
    let host = SearchHostState::default();
    let grants = [
        "doc.primary.read",
        "report.statutory.read",
        "ledger.entry.read",
    ];
    let permits = |ab: &str| grants.contains(&ab);

    // Three ways to find #184 return the same typed key.
    let mut keys = Vec::new();
    for term in ["184", "Поставка", "Кедр"] {
        let mut cursor = None;
        let mut found = Vec::new();
        loop {
            let r = resolve_search_v1(
                &stub,
                &ctx_a,
                &req(term, Some(vec!["document"]), Some(3), cursor),
                &host,
                permits,
            )
            .await?;
            let wire = serde_json::to_value(&r)?;
            for forbidden_count in ["total", "totalCount", "hiddenCount", "matchCount"] {
                assert!(wire.get(forbidden_count).is_none());
            }
            found.extend(r.items.into_iter().map(|i| i.key));
            cursor = r.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        if term == "Кедр" {
            assert_eq!(found, vec![DOC_181, DOC_182, DOC_183, DOC_184]);
        }
        keys.push(found.last().cloned().ok_or("missing #184")?);
    }
    assert_eq!(keys, vec![DOC_184, DOC_184, DOC_184]);

    // "оборотка" resolves to read-only OSV command without querying documents or executing anything.
    let before = stub.calls().len();
    let osv = resolve_search_v1(
        &stub,
        &ctx_a,
        &req("оборотка", Some(vec!["command"]), Some(3), None),
        &host,
        permits,
    )
    .await?;
    assert_eq!(stub.calls().len(), before);
    assert_eq!(osv.items.len(), 1);
    assert_eq!(osv.items[0].kind, SearchItemKind::Command);
    assert_eq!(osv.items[0].key, "cmd_open_osv_rsbu");
    assert_eq!(
        osv.items[0].screen_id.as_deref(),
        Some("analytics.osv_rsbu")
    );
    assert_eq!(osv.items[0].action_id.as_deref(), Some("open"));

    // Repeated search stays purely read-only and idempotent.
    let osv_repeat = resolve_search_v1(
        &stub,
        &ctx_a,
        &req("оборотка", Some(vec!["command"]), Some(3), None),
        &host,
        permits,
    )
    .await?;
    assert_eq!(osv_repeat, osv);
    assert_eq!(stub.calls().len(), before);
    Ok(())
}

#[tokio::test]
async fn two_roles_pairs_and_module_disable_version_fencing() -> Result {
    let stub = LabeledTargetsStub::new();
    let mut host = SearchHostState::default();
    host.module_commands.push(CommandDescriptor {
        key: "cmd_ext_report".into(),
        label: "Внешний отчёт М".into(),
        version: 3,
        role: "chief_accountant".into(),
        route_key: "reports".into(),
        screen_id: "ext.mod_m.report".into(),
        action_id: "open".into(),
        required_abilities: vec!["report.statutory.read".into()],
        synonyms: vec!["модуль м".into()],
        module_id: Some("mod_m".into()),
        module_version: Some(3),
    });
    host.module_epochs.insert(
        "mod_m".into(),
        PlgModuleEpoch {
            module_id: "mod_m".into(),
            generation: 3,
            state: ModuleEpochStatus::Active,
        },
    );

    // Distinct `roles` commands for org_admin vs instance_admin.
    let org_admin = ctx_for(2, "org_admin", 7, "dir_A");
    let inst_admin = ctx_for(2, "instance_admin", 7, "dir_A");
    let org_roles = resolve_search_v1(
        &stub,
        &org_admin,
        &req("roles", Some(vec!["command"]), Some(3), None),
        &host,
        |ab| ab == "authz.role.read",
    )
    .await?;
    let inst_roles = resolve_search_v1(
        &stub,
        &inst_admin,
        &req("roles", Some(vec!["command"]), Some(3), None),
        &host,
        |ab| ab == "authz.role.read",
    )
    .await?;
    assert_eq!(
        org_roles.items[0].screen_id.as_deref(),
        Some("aifina.org_admin.roles")
    );
    assert_eq!(
        org_roles.items[0].action_id.as_deref(),
        Some("review_grant")
    );
    assert_eq!(
        inst_roles.items[0].screen_id.as_deref(),
        Some("aifina.instance_admin.roles")
    );
    assert_eq!(
        inst_roles.items[0].action_id.as_deref(),
        Some("check_scope")
    );
    assert!(stub.calls().is_empty());

    // Active module v3 command is visible; bumping to v4 or disabling removes it.
    let chief = ctx_for(2, "chief_accountant", 7, "dir_A");
    let active = resolve_search_v1(
        &stub,
        &chief,
        &req("модуль м", Some(vec!["command"]), Some(3), None),
        &host,
        |ab| ab == "report.statutory.read",
    )
    .await?;
    assert_eq!(active.items.len(), 1);
    host.module_epochs.insert(
        "mod_m".into(),
        PlgModuleEpoch {
            module_id: "mod_m".into(),
            generation: 4,
            state: ModuleEpochStatus::Active,
        },
    );
    let bumped = resolve_search_v1(
        &stub,
        &chief,
        &req("модуль м", Some(vec!["command"]), Some(3), None),
        &host,
        |ab| ab == "report.statutory.read",
    )
    .await?;
    assert_eq!(bumped.status, "empty");
    assert!(bumped.items.is_empty());

    host.module_epochs.insert(
        "mod_m".into(),
        PlgModuleEpoch {
            module_id: "mod_m".into(),
            generation: 4,
            state: ModuleEpochStatus::Parked,
        },
    );
    let parked = resolve_search_v1(
        &stub,
        &chief,
        &req("модуль м", Some(vec!["command"]), Some(3), None),
        &host,
        |ab| ab == "report.statutory.read",
    )
    .await?;
    assert!(parked.items.is_empty());
    Ok(())
}

#[tokio::test]
async fn z243_rejects_stale_response_foreign_cursor_client_role_and_keeps_legacy_palette() -> Result
{
    let stub = LabeledTargetsStub::new();
    let mut session = PaletteSearchSession::default();
    session.switch_context(OrgId::from_parts(1, 0, 2).as_str(), "chief_accountant", 7);

    let ctx_a1 = ctx_for(2, "chief_accountant", 7, "dir_A");
    let host_a1 = SearchHostState {
        context_epoch: session.context_epoch(),
        ..Default::default()
    };
    let ticket_kedr = session.begin_query("Кедр");
    let kedr_page1 = resolve_search_v1(
        &stub,
        &ctx_a1,
        &req("Кедр", Some(vec!["document"]), Some(3), None),
        &host_a1,
        |ab| ab == "doc.primary.read",
    )
    .await?;
    let old_cursor = kedr_page1.next_cursor.clone().ok_or("missing cursor")?;

    // Type "Порт", switch A -> B -> A, keep policy_epoch=7: old response and cursor are both rejected.
    let _ticket_port = session.begin_query("Порт");
    session.switch_context(OrgId::from_parts(1, 0, 3).as_str(), "chief_accountant", 7);
    session.switch_context(OrgId::from_parts(1, 0, 2).as_str(), "chief_accountant", 7);
    assert!(!session.accept_response(ticket_kedr, &kedr_page1));

    let host_a2 = SearchHostState {
        context_epoch: session.context_epoch(),
        ..Default::default()
    };
    let err = resolve_search_v1(
        &stub,
        &ctx_a1,
        &req("Кедр", Some(vec!["document"]), Some(3), Some(old_cursor)),
        &host_a2,
        |ab| ab == "doc.primary.read",
    )
    .await
    .err()
    .ok_or("foreign cursor unexpectedly accepted")?;
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.search.cursor_scope_mismatch");

    // Fresh query restores active query, row selection, and focus; revocation p8 clears all text.
    let fresh_ticket = session.begin_query("Порт");
    let fresh_resp = resolve_search_v1(
        &stub,
        &ctx_a1,
        &req("Порт", Some(vec!["document"]), Some(3), None),
        &host_a2,
        |ab| ab == "doc.primary.read",
    )
    .await?;
    assert!(session.accept_response(fresh_ticket, &fresh_resp));
    session.set_selection_and_focus(DOC_184, "palette_input");
    assert_eq!(session.active_query(), "Порт");
    assert_eq!(session.selected_key(), Some(DOC_184));
    assert_eq!(session.focus_target(), Some("palette_input"));

    session.clear_on_revocation(8);
    assert_eq!(session.active_query(), "");
    assert_eq!(session.selected_key(), None);
    assert_eq!(session.focus_target(), None);

    // Unsupported kind returns explicit 422 restriction.
    let bad_kind = resolve_search_v1(
        &stub,
        &ctx_a1,
        &req("Кедр", Some(vec!["secret_blob"]), Some(3), None),
        &host_a2,
        |ab| ab == "doc.primary.read",
    )
    .await
    .err()
    .ok_or("unknown kind unexpectedly allowed")?;
    assert_eq!(bad_kind.status, 422);
    assert!(bad_kind.detail.contains("Unsupported target kind"));

    // Client-supplied role/permissions are rejected by strict DTO deserialization.
    let injected = json!({
        "schemaVersion": SEARCH_SCHEMA_V1,
        "query": "roles",
        "role": "instance_admin",
        "permissions": ["authz.role.read"]
    });
    assert!(serde_json::from_value::<SearchRequestV1>(injected).is_err());

    // Legacy palette stays compatible on the untouched path.
    let legacy = resolve(
        &stub,
        &ctx_a1,
        "studio.palette",
        "184",
        BusinessDate::new(2026, 12, 24)?,
        |ab| ab == "doc.primary.read",
    )
    .await?;
    let legacy_json = serde_json::to_value(legacy)?;
    assert_eq!(legacy_json["items"][0]["id"], DOC_184);
    Ok(())
}

#[tokio::test]
async fn mixed_search_emits_command_page_when_documents_fill_limit() -> Result {
    let stub = LabeledTargetsStub::new();
    let ctx_a = ctx_for(2, "chief_accountant", 7, "dir_A");
    let host = SearchHostState::default();
    let permits = |ab: &str| ab == "doc.primary.read" || ab == "doc.primary.draft";

    // Page 1: `kinds = None` (document + command), `limit = 1`, 1 matching document (`doc_next_cursor = None`),
    // plus matching command `cmd_chief_primary_docs` (synonym "поставка").
    let page1 = resolve_search_v1(
        &stub,
        &ctx_a,
        &req("поставка", None, Some(1), None),
        &host,
        permits,
    )
    .await?;
    assert_eq!(page1.status, "ok");
    assert_eq!(page1.items.len(), 1);
    assert_eq!(page1.items[0].kind, SearchItemKind::Document);
    assert_eq!(page1.items[0].key, DOC_184);
    let raw_filter = stub.calls()[0].1["id"]
        .as_str()
        .ok_or("missing filters[\"id\"]")?
        .to_owned();
    let parsed_filter: Value = serde_json::from_str(&raw_filter)?;
    assert_eq!(parsed_filter["query"], "поставка");
    assert_eq!(parsed_filter["limit"], 1);
    let cur = page1
        .next_cursor
        .clone()
        .ok_or("expected command phase cursor when documents fill limit")?;

    // Page 2: transitions to command phase at index 0 without re-querying documents or duplicating keys.
    let calls_after_p1 = stub.calls().len();
    let page2 = resolve_search_v1(
        &stub,
        &ctx_a,
        &req("поставка", None, Some(1), Some(cur)),
        &host,
        permits,
    )
    .await?;
    assert_eq!(stub.calls().len(), calls_after_p1);
    assert_eq!(page2.status, "ok");
    assert_eq!(page2.items.len(), 1);
    assert_eq!(page2.items[0].kind, SearchItemKind::Command);
    assert_eq!(page2.items[0].key, "cmd_chief_primary_docs");
    assert!(page2.next_cursor.is_none());
    Ok(())
}
