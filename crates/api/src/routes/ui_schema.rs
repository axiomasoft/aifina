//! Authenticated workspace navigation, screen and scoped palette routes.
use crate::{
    middleware::{PipelineRequestContext, current_epoch_secs},
    router::ApiState,
    wire::{jcs_json_response, jcs_problem_response},
};
use aifina_authz::PersonaId;
use aifina_core::{BusinessDate, ProblemDetails};
use aifina_studio::adapters::{
    palette_search::{SEARCH_SCHEMA_V1, SearchHostState, SearchRequestV1, resolve_search_v1},
    persona::{destination, resolve},
};
use axum::{
    Router,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use utoipa::ToSchema;

/// A built-in navigation destination returned by `GET /api/v1/ui/shell`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct UiDestinationDto {
    /// Granted persona role key.
    pub role: String,
    /// Target managed-form screen key.
    pub screen_key: String,
    /// Human-readable workspace title.
    pub title: String,
    /// Ordered navigation sections enabled for the role.
    pub nav_sections: Vec<String>,
    /// Default grid density row height in pixels.
    pub row_height_px: u16,
}

/// An authorized navigation item projected from an active `aifina-sdk` module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SdkNavItemDto {
    /// Owning module identifier.
    pub module_id: String,
    /// Stable navigation item key.
    pub item_id: String,
    /// Navigation group name.
    pub group: String,
    /// Display label.
    pub label: String,
    /// Target client route path.
    pub route_path: String,
    /// Optional icon identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Deterministic sort priority.
    pub priority: i32,
}

/// Typed response payload for `GET /api/v1/ui/shell`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct UiShellResponseDto {
    /// Active persona destination, or `null` when the active role has no UI destination.
    #[schema(required = true)]
    pub active: Option<UiDestinationDto>,
    /// All persona destinations currently permitted for the authenticated actor.
    pub destinations: Vec<UiDestinationDto>,
    /// Current organization authorization rules version (`p<N>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions_version: Option<String>,
    /// Authoritative server UTC epoch seconds used by clients to anchor expiry timers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_time_secs: Option<i64>,
    /// Earliest future assignment transition/expiry epoch seconds for the authenticated actor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to_secs: Option<i64>,
    /// Authorized navigation items from active `aifina-sdk` modules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sdk_navigation: Vec<SdkNavItemDto>,
}

fn destination_dto(role: &str) -> Result<Option<UiDestinationDto>, ProblemDetails> {
    let Some(dest) = destination(role) else {
        return Ok(None);
    };
    let val = serde_json::to_value(&dest)
        .map_err(|e| ProblemDetails::from_code("aifina.studio.invalid_schema", e.to_string()))?;
    serde_json::from_value(val)
        .map(Some)
        .map_err(|e| ProblemDetails::from_code("aifina.studio.invalid_schema", e.to_string()))
}

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/ui/shell", get(shell))
        .route("/api/v1/ui/screens/{screen_key}", get(screen))
        .route("/api/v1/ui/command-palette/search", post(palette))
}
fn response<T: serde::Serialize>(result: Result<T, ProblemDetails>) -> Response {
    match result {
        Ok(v) => jcs_json_response(StatusCode::OK, &v, &[]),
        Err(e) => jcs_problem_response(&e),
    }
}
#[utoipa::path(
    get,
    path = "/api/v1/ui/shell",
    tag = "studio",
    responses(
        (status = 200, description = "Assigned workspace destinations", body = UiShellResponseDto),
        (status = 401, description = "Authentication required", body = crate::openapi::ProblemDetailsDto, content_type = "application/problem+json"),
        (status = 403, description = "Permission denied", body = crate::openapi::ProblemDetailsDto, content_type = "application/problem+json"),
        (status = 502, description = "Authz runtime unavailable", body = crate::openapi::ProblemDetailsDto, content_type = "application/problem+json"),
        (status = 503, description = "Authentication dependency unavailable", body = crate::openapi::ProblemDetailsDto, content_type = "application/problem+json")
    )
)]
pub(crate) async fn shell(
    State(state): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    let ctx = &c.tenant_ctx;
    let now = current_epoch_secs(&state);
    let sdk_navigation = match erp_sdk_authz::PolicySnapshotProvider::resolve_snapshot(
        state.sdk_runtime.policy_resolver.as_ref(),
        ctx,
    )
    .await
    {
        Ok(snap) if ctx.policy_epoch == snap.expected_policy_epoch => state
            .sdk_runtime
            .host
            .ui_registry()
            .resolve_navigation(ctx, &snap)
            .items
            .into_iter()
            .filter(|item| state.sdk_runtime.is_module_active(item.module_id.as_str()))
            .map(|item| SdkNavItemDto {
                module_id: item.module_id.to_string(),
                item_id: item.id,
                group: item.group_id,
                label: item.title,
                route_path: item.route_path,
                icon: item.icon,
                priority: item.order,
            })
            .collect(),
        _ => Vec::new(),
    };
    let mut resp = response(state.authz.with_lock(|s| {
        let roles = s
            .registry
            .allowed_personas(&ctx.org_id, ctx.actor_id.as_str(), now);
        let active = PersonaId::for_navigation(&ctx.active_role_id)
            .filter(|persona| roles.contains(persona))
            .map(|persona| destination_dto(persona.as_str()))
            .transpose()?
            .flatten();
        let mut destinations = Vec::new();
        for role in roles {
            if let Some(dto) = destination_dto(role.as_str())? {
                destinations.push(dto);
            }
        }
        let permissions_version = Some(format!("p{}", s.registry.rules_version(&ctx.org_id)));
        let valid_to_secs =
            s.registry
                .next_assignment_transition_secs(&ctx.org_id, ctx.actor_id.as_str(), now);
        Ok(UiShellResponseDto {
            active,
            destinations,
            permissions_version,
            server_time_secs: Some(now),
            valid_to_secs,
            sdk_navigation,
        })
    }));
    if resp.status().is_success()
        && let Ok(hv) = axum::http::HeaderValue::from_str(ctx.org_id.as_str())
    {
        resp.headers_mut()
            .insert(axum::http::HeaderName::from_static("x-aifina-org-id"), hv);
    }
    resp
}
#[derive(Default, Deserialize)]
pub(crate) struct Page {
    #[serde(default)]
    after: String,
}
#[utoipa::path(get,path="/api/v1/ui/screens/{screen_key}", operation_id="ui_screen_get",tag="studio",params(("screen_key"=String,Path),("after"=Option<String>,Query)),responses((status=200,description="Compiled AXF screen and visible drafts")))]
pub(crate) async fn screen(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path(key): Path<String>,
    Query(page): Query<Page>,
) -> Response {
    load(&s, &c, &key, &page.after).await
}
#[utoipa::path(post,path="/api/v1/ui/command-palette/search",tag="studio",request_body=Object,responses((status=200,description="Visible primary drafts or v1 scoped search targets")))]
pub(crate) async fn palette(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    match c.parsed_body.get("schemaVersion") {
        None => {
            if let Some(q) = c.parsed_body["query"].as_str() {
                load(&s, &c, "studio.palette", q).await
            } else {
                jcs_problem_response(
                    &ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        "Missing search query",
                    )
                    .with_status(422),
                )
            }
        }
        Some(ver) if ver.as_str() == Some(SEARCH_SCHEMA_V1) => {
            let Ok(req) = serde_json::from_value::<SearchRequestV1>(c.parsed_body.clone()) else {
                // Static message: never echo search query text or client-injected fields.
                return jcs_problem_response(
                    &ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        "Invalid search request payload",
                    )
                    .with_status(422)
                    .with_retryable(false),
                );
            };
            response(load_search_v1(&s, &c, &req, &SearchHostState::default()).await)
        }
        Some(_) => jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "Unsupported search schemaVersion; expected aifina.search/v1",
            )
            .with_status(422)
            .with_retryable(false),
        ),
    }
}

fn forbidden_search() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.permission_denied",
        "Search unavailable for current role or expired assignment; open menu or help",
    )
    .with_status(403)
    .with_retryable(false)
}

async fn load_search_v1(
    s: &ApiState,
    c: &PipelineRequestContext,
    req: &SearchRequestV1,
    host: &SearchHostState,
) -> Result<aifina_studio::adapters::palette_search::SearchResponseV1, ProblemDetails> {
    let now_start = current_epoch_secs(s);
    let snap_start = s
        .authz
        .compile_snapshot_for_ctx(&c.tenant_ctx, now_start)
        .map_err(|_| forbidden_search())?;
    let mut effective_ctx = c.tenant_ctx.clone();
    effective_ctx.policy_epoch = snap_start.rules_version;

    let mut result = resolve_search_v1(
        s.semantic_query.as_ref(),
        &effective_ctx,
        req,
        host,
        |ability| {
            s.authz
                .evaluate_and_record_trace(&effective_ctx, ability, &Default::default(), now_start)
                .is_ok_and(|(_, denied)| denied.is_none())
        },
    )
    .await?;

    // Merge authorized hits from dynamically registered aifina-sdk search sources additively.
    if let Ok(sdk_snap) = erp_sdk_authz::PolicySnapshotProvider::resolve_snapshot(
        s.sdk_runtime.policy_resolver.as_ref(),
        &effective_ctx,
    )
    .await
        && let Ok(sdk_hits) = s
            .sdk_runtime
            .host
            .ui_registry()
            .search(
                &effective_ctx,
                &sdk_snap,
                &aifina_ports::integrations::SearchQuery {
                    text: req.query.clone(),
                    kinds: Vec::new(),
                    limit: u32::try_from(req.limit.unwrap_or(20)).unwrap_or(20),
                },
            )
            .await
    {
        for hit in sdk_hits {
            result
                .items
                .push(aifina_studio::adapters::palette_search::SearchItemV1 {
                    kind: if hit.kind.eq_ignore_ascii_case("command") {
                        aifina_studio::adapters::palette_search::SearchItemKind::Command
                    } else {
                        aifina_studio::adapters::palette_search::SearchItemKind::Document
                    },
                    key: hit.key,
                    label: hit.label,
                    version: 1,
                    role: effective_ctx.active_role_id.clone(),
                    route_key: hit.target,
                    screen_id: hit.screen_id,
                    action_id: None,
                });
        }
        // Merge ecosystem SearchProviderPort hits with fail-closed ability filtering.
        for provider in s.sdk_runtime.host.ecosystem_search_providers() {
            let limit = u32::try_from(req.limit.unwrap_or(20)).unwrap_or(20);
            if let Ok(items) = provider.search(&effective_ctx, &req.query, limit).await {
                for item in items {
                    if let Some(ab) = item.required_ability.as_deref()
                        && !sdk_snap.granted_abilities.has(ab)
                    {
                        continue;
                    }
                    result
                        .items
                        .push(aifina_studio::adapters::palette_search::SearchItemV1 {
                            kind: if item.kind.eq_ignore_ascii_case("command") {
                                aifina_studio::adapters::palette_search::SearchItemKind::Command
                            } else {
                                aifina_studio::adapters::palette_search::SearchItemKind::Document
                            },
                            key: item.id,
                            label: item.title,
                            version: 1,
                            role: effective_ctx.active_role_id.clone(),
                            route_key: item.route_path,
                            screen_id: None,
                            action_id: None,
                        });
                }
            }
        }
    }

    // Re-check assignment expiry (now >= T) and policy epoch right before emitting results.
    let now_end = current_epoch_secs(s);
    let snap_end = s
        .authz
        .compile_snapshot_for_ctx(&c.tenant_ctx, now_end)
        .map_err(|_| forbidden_search())?;
    if snap_end.rules_version != snap_start.rules_version
        || snap_end.active_persona != snap_start.active_persona
    {
        return Err(forbidden_search());
    }
    Ok(result)
}
async fn load(s: &ApiState, c: &PipelineRequestContext, key: &str, term: &str) -> Response {
    let now = current_epoch_secs(s);
    response(
        async {
            let day = jiff::Timestamp::from_second(now)
                .map_err(|e| ProblemDetails::from_code("aifina.core.invalid_date", e.to_string()))?
                .to_zoned(jiff::tz::TimeZone::UTC)
                .date();
            let date = BusinessDate::parse(&day.to_string()).map_err(|e| {
                ProblemDetails::from_code("aifina.core.invalid_date", e.to_string())
            })?;
            resolve(
                s.semantic_query.as_ref(),
                &c.tenant_ctx,
                key,
                term,
                date,
                |ability| {
                    s.authz
                        .evaluate_and_record_trace(&c.tenant_ctx, ability, &Default::default(), now)
                        .is_ok_and(|(_, denied)| denied.is_none())
                },
            )
            .await
        }
        .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openapi::build_canonical_openapi_document;
    use axum::body::to_bytes;
    use axum::http::header::CONTENT_TYPE;
    use serde_json::{Value, json};

    #[test]
    fn openapi_declares_typed_ui_shell_success_and_error_responses() {
        let doc = build_canonical_openapi_document();
        let op = &doc["paths"]["/api/v1/ui/shell"]["get"];
        assert_eq!(
            op["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
            json!("#/components/schemas/UiShellResponseDto")
        );
        for status in ["401", "403", "502", "503"] {
            assert_eq!(
                op["responses"][status]["content"]["application/problem+json"]["schema"]["$ref"],
                json!("#/components/schemas/ProblemDetailsDto"),
                "missing typed problem+json error schema for HTTP {status}"
            );
        }
        let shell_schema = &doc["components"]["schemas"]["UiShellResponseDto"];
        let shell_required = shell_schema["required"]
            .as_array()
            .expect("UiShellResponseDto required array");
        for field in ["active", "destinations"] {
            assert!(
                shell_required.iter().any(|v| v == field),
                "UiShellResponseDto missing required field {field}"
            );
        }
        let active_schema = &shell_schema["properties"]["active"];
        let active_allows_null = active_schema["nullable"] == json!(true)
            || active_schema["type"]
                .as_array()
                .is_some_and(|types| types.iter().any(|t| t == "null"))
            || ["oneOf", "anyOf"].iter().any(|kw| {
                active_schema[*kw]
                    .as_array()
                    .is_some_and(|variants| variants.iter().any(|v| v["type"] == "null"))
            });
        assert!(
            active_allows_null,
            "UiShellResponseDto.active must allow null: {active_schema}"
        );
        let dest_schema = &doc["components"]["schemas"]["UiDestinationDto"];
        let required = dest_schema["required"].as_array().expect("required array");
        for field in ["role", "screenKey", "title", "navSections", "rowHeightPx"] {
            assert!(
                required.iter().any(|v| v == field),
                "UiDestinationDto missing required field {field}"
            );
        }
        assert_eq!(shell_schema["additionalProperties"], json!(false));
        assert_eq!(dest_schema["additionalProperties"], json!(false));
    }

    #[tokio::test]
    async fn ui_shell_dto_matches_live_destination_and_rejects_unknown_fields() {
        let active = destination_dto("owner")
            .expect("convert owner")
            .expect("owner destination");
        let chief = destination_dto("chief_accountant")
            .expect("convert chief")
            .expect("chief destination");
        let payload = UiShellResponseDto {
            active: Some(active.clone()),
            destinations: vec![active, chief],
            permissions_version: Some("p7".to_owned()),
            server_time_secs: Some(1_766_000_050),
            valid_to_secs: Some(1_766_000_100),
            sdk_navigation: Vec::new(),
        };

        // Parity with legacy serde_json::to_value(destination(...)) wire shape.
        let legacy_active =
            serde_json::to_value(destination("owner").expect("owner")).expect("val");
        let dto_active = serde_json::to_value(&payload.active).expect("dto val");
        assert_eq!(dto_active, legacy_active);

        let resp = response(Ok(payload.clone()));
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/json; charset=utf-8")
        );
        let bytes = to_bytes(resp.into_body(), 64 * 1024).await.expect("body");
        let roundtrip: UiShellResponseDto =
            serde_json::from_slice(&bytes).expect("roundtrip UiShellResponseDto");
        assert_eq!(roundtrip, payload);

        // Negative: unknown field must be rejected rather than silently accepted.
        let mut unknown = serde_json::to_value(&payload).expect("value");
        unknown
            .as_object_mut()
            .expect("object")
            .insert("unexpectedField".to_owned(), json!("boom"));
        assert!(serde_json::from_value::<UiShellResponseDto>(unknown).is_err());

        // Negative: catalog error responses emit problem+json with native SDK statuses (no override).
        for (expected_status, code) in [
            (401, "aifina.auth.unauthenticated"),
            (403, "aifina.auth.permission_denied"),
            (502, "aifina.infra.upstream_unavailable"),
        ] {
            let err = ProblemDetails::from_code(code, "denied");
            assert_eq!(
                err.status, expected_status,
                "unexpected catalog status for {code}"
            );
            let eresp = response::<UiShellResponseDto>(Err(err));
            assert_eq!(eresp.status().as_u16(), expected_status);
            assert_eq!(
                eresp
                    .headers()
                    .get(CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok()),
                Some("application/problem+json; charset=utf-8")
            );
            let ebytes = to_bytes(eresp.into_body(), 64 * 1024)
                .await
                .expect("err body");
            let ejson: Value = serde_json::from_slice(&ebytes).expect("err json");
            for field in [
                "type",
                "title",
                "status",
                "detail",
                "code",
                "category",
                "retryable",
            ] {
                assert!(
                    ejson.get(field).is_some(),
                    "missing {field} in {expected_status} error"
                );
            }
        }
    }

    #[tokio::test]
    async fn ui_shell_drops_active_when_assignment_expired() {
        let org = aifina_core::OrgId::from_parts(1, 0, 2);
        let actor = aifina_core::ActorId::from_parts(1, 0, 3);
        let state = Arc::new(ApiState::new(
            crate::router::ApiConfig::default(),
            tokio_util::sync::CancellationToken::new(),
        ));
        let now = 1_766_000_050i64;
        state.set_clock_override_epoch_secs(Some(now));
        state
            .authz
            .with_lock(|authz| {
                authz.registry.grant_role_to_user(
                    aifina_authz::UserRoleAssignment {
                        id: "asgn_shell_exp".into(),
                        org_id: org.clone(),
                        user_id: actor.to_string(),
                        role_id: PersonaId::OrgAdmin.builtin_role_key().into(),
                        valid_from_secs: now - 10,
                        valid_to_secs: Some(now + 10),
                        granted_by: "owner".into(),
                        grant_reason: "shell_expiry_test".into(),
                    },
                    |_| Ok(()),
                )?;
                Ok(())
            })
            .expect("grant org_admin");
        let tenant_ctx = aifina_core::TenantCtx {
            tenant_id: aifina_core::TenantId::from_parts(1, 0, 1),
            org_id: org,
            actor_id: actor,
            actor_kind: aifina_core::ActorKind::Human,
            session_id: aifina_core::SessionId::from_parts(1, 0, 4),
            active_role_id: "org_admin".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: aifina_core::CommandReceiptId::from_parts(1, 0, 5),
            visible_direction_ids: String::new(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let pctx = PipelineRequestContext {
            rls_prologue: crate::middleware::pdp_and_rls_prologue::build_validated_8guc_prologue(
                &tenant_ctx,
                false,
                1,
            )
            .expect("prologue"),
            tenant_ctx,
            parsed_body: Value::Null,
            traceparent: "00-00000000000000000000000000000001-0000000000000001-01".into(),
            idempotency_claim: None,
            human_actor_proof: None,
            held_shared_pod_permit: false,
            partner_binding: None,
            partner_context: None,
            distributed_epochs: None,
        };

        // Before expiry: active is populated.
        let ok_resp = shell(State(state.clone()), Extension(pctx.clone())).await;
        assert_eq!(ok_resp.status(), StatusCode::OK);
        let ok_body: UiShellResponseDto = serde_json::from_slice(
            &to_bytes(ok_resp.into_body(), 64 * 1024)
                .await
                .expect("body"),
        )
        .expect("dto");
        assert_eq!(
            ok_body.active.as_ref().map(|d| d.role.as_str()),
            Some("org_admin")
        );
        assert_eq!(ok_body.destinations.len(), 1);

        // At expiry (now == valid_to_secs): active MUST be None even when called without Barrier 4.
        state.set_clock_override_epoch_secs(Some(now + 10));
        let exp_resp = shell(State(state), Extension(pctx)).await;
        assert_eq!(exp_resp.status(), StatusCode::OK);
        let exp_body: UiShellResponseDto = serde_json::from_slice(
            &to_bytes(exp_resp.into_body(), 64 * 1024)
                .await
                .expect("body"),
        )
        .expect("dto");
        assert!(exp_body.active.is_none());
        assert!(exp_body.destinations.is_empty());
    }
}

#[cfg(test)]
#[path = "ui_schema_shell_tests.rs"]
mod shell_tests;

#[cfg(test)]
#[path = "ui_schema_palette_tests.rs"]
mod palette_tests;
