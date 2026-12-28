//! Read-only HTTP routes for masked HR employee cards and purpose-bound reveal (`L49a` / `Z215`).
//!
//! Enforces live `hr.employee.read` AND `pii.subject.read` on every request, checks assignment
//! revocation both before and after DB reads (`0 TTL`), writes fail-closed `authz_read_audit`
//! before any purpose-bound reveal, and emits only safe RFC 9457 codes with zero PII.

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::ProblemDetails;
use aifina_ports::QueryRequest;
use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path as AxumPath, Query, State};
use axum::http::{Response, StatusCode};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};

#[path = "hr_pii_export.rs"]
mod export;

use super::admin_access::permits_live;
use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::router::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response};

pub(super) fn no_store() -> Vec<(&'static str, String)> {
    vec![("cache-control", "private, no-store".to_owned())]
}

pub(super) fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.permission_denied",
        "Access to employee personal fields is denied or revoked",
    )
    .with_status(403)
    .with_retryable(false)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmployeesQuery {
    #[serde(default)]
    filter: Option<String>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenEmployeeQuery {
    #[serde(default)]
    reveal_purpose: Option<String>,
}

fn check_hr_pii_access(
    state: &ApiState,
    ctx: &aifina_core::TenantCtx,
    now: i64,
) -> Result<u64, ProblemDetails> {
    let snap = state
        .authz
        .compile_snapshot_for_ctx(ctx, now)
        .map_err(|_| denied())?;
    if !permits_live(state, ctx, "hr.employee.read", now)
        || !permits_live(state, ctx, "pii.subject.read", now)
    {
        return Err(denied());
    }
    Ok(snap.rules_version)
}

pub(super) fn tail_mask(raw: &str, keep: usize) -> String {
    let chars: Vec<char> = raw.chars().collect();
    if chars.len() <= keep {
        return format!("•••{raw}");
    }
    let suffix: String = chars[chars.len() - keep..].iter().collect();
    format!("•••{suffix}")
}

pub(super) fn opt_str<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

async fn handle_list_employees(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Query(q): Query<EmployeesQuery>,
) -> Response<Body> {
    let corr = pctx.tenant_ctx.correlation_id.to_string();
    let now_start = current_epoch_secs(&state);
    let epoch_start = match check_hr_pii_access(&state, &pctx.tenant_ctx, now_start) {
        Ok(v) => v,
        Err(p) => return jcs_problem_response(&p.with_correlation_id(corr)),
    };
    let mut ctx = pctx.tenant_ctx.clone();
    ctx.policy_epoch = epoch_start;

    let persons_page = match state
        .semantic_query
        .execute(
            &ctx,
            QueryRequest {
                view_key: "hr.person.read".to_owned(),
                filters: json!({}),
                cursor: None,
                limit: 100,
            },
        )
        .await
    {
        Ok(p) => p,
        Err(_) => {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "Employee register is temporarily unavailable",
                )
                .with_status(503)
                .with_correlation_id(corr),
            );
        }
    };
    let employments_page = match state
        .semantic_query
        .execute(
            &ctx,
            QueryRequest {
                view_key: "hr.employment.list".to_owned(),
                filters: json!({}),
                cursor: None,
                limit: 100,
            },
        )
        .await
    {
        Ok(p) => p,
        Err(_) => {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "Employment scope is temporarily unavailable",
                )
                .with_status(503)
                .with_correlation_id(corr),
            );
        }
    };

    let now_end = current_epoch_secs(&state);
    let Ok(epoch_end) = check_hr_pii_access(&state, &pctx.tenant_ctx, now_end) else {
        return jcs_problem_response(&denied().with_correlation_id(corr));
    };
    if epoch_end != epoch_start {
        return jcs_problem_response(&denied().with_correlation_id(corr));
    }

    let mut dir_by_person: BTreeMap<String, String> = BTreeMap::new();
    if let Some(emps) = employments_page
        .data
        .get("employments")
        .and_then(Value::as_array)
    {
        for emp in emps {
            let pid = opt_str(emp, "personId");
            let dir = opt_str(emp, "directionId");
            if !pid.is_empty() && !dir.is_empty() {
                dir_by_person
                    .entry(pid.to_owned())
                    .or_insert_with(|| dir.to_owned());
            }
        }
    }

    let wildcard = ctx.visible_direction_ids.trim() == "*";
    let filter_norm = q
        .filter
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default();
    let cursor = q.cursor.as_deref().map(str::trim).unwrap_or("");
    let limit = q.limit.unwrap_or(50).clamp(1, 100) as usize;

    let mut items = Vec::new();
    let mut has_more = false;
    let mut next_cursor: Option<String> = None;

    if let Some(persons) = persons_page.data.get("persons").and_then(Value::as_array) {
        let mut sorted: Vec<&Value> = persons.iter().collect();
        sorted.sort_by(|a, b| opt_str(a, "id").cmp(opt_str(b, "id")));
        for person in sorted {
            let pid = opt_str(person, "id");
            if pid.is_empty() {
                continue;
            }
            let dept = dir_by_person.get(pid).map(String::as_str).unwrap_or("");
            if !wildcard && dept.is_empty() {
                continue;
            }
            if !cursor.is_empty() && pid <= cursor {
                continue;
            }
            let masked_label = format!("Сотрудник {}", tail_mask(pid, 4));
            let masked_id = tail_mask(opt_str(person, "snilsBlindIdx"), 4);
            if !filter_norm.is_empty()
                && !pid.to_lowercase().contains(&filter_norm)
                && !masked_label.to_lowercase().contains(&filter_norm)
                && !dept.to_lowercase().contains(&filter_norm)
            {
                continue;
            }
            if items.len() == limit {
                has_more = true;
                break;
            }
            next_cursor = Some(pid.to_owned());
            items.push(json!({
                "employeeId": pid,
                "orgId": ctx.org_id.as_str(),
                "maskedLabel": masked_label,
                "departmentLabel": if dept.is_empty() { "Общий контур" } else { dept },
                "maskedIdentifier": masked_id,
            }));
        }
    }

    let complete = !has_more;
    let returned_cursor = if has_more { next_cursor } else { None };
    jcs_json_response(
        StatusCode::OK,
        &json!({
            "orgId": ctx.org_id.as_str(),
            "canReadEmployee": true,
            "canReadPii": true,
            "complete": complete,
            "permissionsVersion": format!("p{epoch_end}"),
            "filterApplied": q.filter.unwrap_or_default(),
            "nextCursor": returned_cursor,
            "items": items,
        }),
        &no_store(),
    )
}

async fn handle_open_employee(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    AxumPath(employee_id): AxumPath<String>,
    Query(q): Query<OpenEmployeeQuery>,
) -> Response<Body> {
    let corr = pctx.tenant_ctx.correlation_id.to_string();
    let now_start = current_epoch_secs(&state);
    let epoch_start = match check_hr_pii_access(&state, &pctx.tenant_ctx, now_start) {
        Ok(v) => v,
        Err(p) => return jcs_problem_response(&p.with_correlation_id(corr)),
    };
    let mut ctx = pctx.tenant_ctx.clone();
    ctx.policy_epoch = epoch_start;

    let person_page = match state
        .semantic_query
        .execute(
            &ctx,
            QueryRequest {
                view_key: "hr.person.read".to_owned(),
                filters: json!({ "personId": employee_id }),
                cursor: None,
                limit: 1,
            },
        )
        .await
    {
        Ok(p) => p,
        Err(_) => return jcs_problem_response(&denied().with_correlation_id(corr)),
    };
    let Some(person) = person_page
        .data
        .get("persons")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .cloned()
    else {
        return jcs_problem_response(&denied().with_correlation_id(corr));
    };

    if ctx.visible_direction_ids.trim() != "*" {
        let emps = state
            .semantic_query
            .execute(
                &ctx,
                QueryRequest {
                    view_key: "hr.employment.list".to_owned(),
                    filters: json!({ "personId": employee_id }),
                    cursor: None,
                    limit: 10,
                },
            )
            .await;
        let has_visible = emps.ok().is_some_and(|p| {
            p.data
                .get("employments")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
        });
        if !has_visible {
            return jcs_problem_response(&denied().with_correlation_id(corr));
        }
    }

    let purpose = q
        .reveal_purpose
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut reveal_allowed = false;
    let mut revealed_label = "";
    let mut revealed_value = String::new();
    let mut history_entries: Vec<String> = Vec::new();
    let mut search_hints: Vec<String> = Vec::new();
    let mut preview_text = String::new();

    if let Some(purpose_str) = purpose {
        if !ctx.read_sensitive
            || !permits_live(
                &state,
                &pctx.tenant_ctx,
                "payroll.sensitive.read",
                now_start,
            )
        {
            return jcs_problem_response(&denied().with_correlation_id(corr));
        }
        let vault_id = opt_str(&person, "hrPiiVaultId");
        if vault_id.is_empty() {
            return jcs_problem_response(&denied().with_correlation_id(corr));
        }
        let vault_res = state
            .semantic_query
            .execute(
                &ctx,
                QueryRequest {
                    view_key: "hr.pii_vault.reveal".to_owned(),
                    filters: json!({ "vaultId": vault_id }),
                    cursor: None,
                    limit: 1,
                },
            )
            .await;
        let vault = match vault_res {
            Ok(p) => p.data,
            Err(err) if err.status == 503 => {
                return jcs_problem_response(
                    &ProblemDetails::from_code(
                        "aifina.authz.audit_read_obligation_failed",
                        "Mandatory read audit unavailable; reveal closed",
                    )
                    .with_status(503)
                    .with_correlation_id(corr),
                );
            }
            Err(_) => return jcs_problem_response(&denied().with_correlation_id(corr)),
        };
        let audit_id = opt_str(&vault, "auditId");
        let subject_id = opt_str(&vault, "subjectId");
        reveal_allowed = true;
        revealed_label = "Защищённый идентификатор (по цели)";
        revealed_value = format!("subject:{subject_id}");
        history_entries.push(format!("audit:{audit_id} purpose:{purpose_str}"));
        search_hints.push(format!("subject:{subject_id}"));
        preview_text = format!("Раскрытие по цели {purpose_str}: subject:{subject_id}");
    }

    // Post-read 0-TTL check: if p7 -> p8 revoked during read/reveal, drop ALL data.
    let now_end = current_epoch_secs(&state);
    let Ok(epoch_end) = check_hr_pii_access(&state, &pctx.tenant_ctx, now_end) else {
        return jcs_problem_response(&denied().with_correlation_id(corr));
    };
    if epoch_end != epoch_start {
        return jcs_problem_response(&denied().with_correlation_id(corr));
    }

    let pid = opt_str(&person, "id");
    jcs_json_response(
        StatusCode::OK,
        &json!({
            "employeeId": pid,
            "orgId": ctx.org_id.as_str(),
            "canReadEmployee": true,
            "canReadPii": true,
            "permissionsVersion": format!("p{epoch_end}"),
            "maskedName": format!("Сотрудник {}", tail_mask(pid, 4)),
            "maskedIdentifier": tail_mask(opt_str(&person, "snilsBlindIdx"), 4),
            "revealAllowed": reveal_allowed,
            "revealedFieldLabel": revealed_label,
            "revealedFieldValue": revealed_value,
            "historyEntries": history_entries,
            "searchHints": search_hints,
            "previewText": preview_text,
        }),
        &no_store(),
    )
}

/// Mounts HR masked employee card and revocable XLSX export routes.
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/hr/employees", get(handle_list_employees))
        .route(
            "/api/v1/hr/employees/export/xlsx",
            post(export::handle_create_export),
        )
        .route(
            "/api/v1/hr/employees/export/{exportId}",
            get(export::handle_download_export),
        )
        .route(
            "/api/v1/hr/employees/export/{exportId}/revoke",
            post(export::handle_revoke_export),
        )
        .route(
            "/api/v1/hr/employees/{employeeId}",
            get(handle_open_employee),
        )
}
