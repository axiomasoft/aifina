//! Masked HR employee `.xlsx` export with revocable download links (`L57` / `Z223`).
//!
//! Enforces live `hr.employee.read`, `pii.subject.read`, and `report.export.download` on issuance
//! AND on every download/replay (`0 TTL`), never requests `payroll.sensitive.read` or reveal, never
//! writes hidden columns or unmasked PII into worksheets/metadata/previews, and accounts for
//! already-issued downloads separately from rejected post-revocation replays.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use axum::body::Body;
use axum::extract::{Extension, Path as AxumPath, State};
use axum::http::{Response, StatusCode};
use aifina_core::{PrefixedUlid, ProblemDetails};
use aifina_ports::QueryRequest;
use aifina_render::xlsx_writer::{XlsxCell, write_xlsx_constant_memory};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{denied, no_store, opt_str, tail_mask};
use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::router::ApiState;
use crate::routes::admin_access::permits_live;
use crate::wire::{jcs_json_response, jcs_problem_response};

const XLSX_MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const ALLOWED_COLUMNS: [&str; 4] = [
    "employeeId",
    "maskedLabel",
    "departmentLabel",
    "maskedIdentifier",
];

struct ExportRecord {
    org_id: String,
    actor_id: String,
    policy_epoch: u64,
    revoked: bool,
    sha256_hex: String,
    bytes: Vec<u8>,
    download_count: u64,
}

fn export_registry() -> &'static Mutex<BTreeMap<String, ExportRecord>> {
    static REG: OnceLock<Mutex<BTreeMap<String, ExportRecord>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn check_export_access(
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
        || !permits_live(state, ctx, "report.export.download", now)
    {
        return Err(denied());
    }
    Ok(snap.rules_version)
}

fn link_revoked() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.export_link_revoked",
        "Export download link has been revoked",
    )
    .with_status(403)
    .with_retryable(false)
}

/// Issue a masked `.xlsx` employee export and return its preview and revocable link.
pub(super) async fn handle_create_export(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let corr = pctx.tenant_ctx.correlation_id.to_string();
    let now_start = current_epoch_secs(&state);
    let epoch_start = match check_export_access(&state, &pctx.tenant_ctx, now_start) {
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

    // Post-read 0-TTL check: reject if permissions changed or were revoked mid-read.
    let now_end = current_epoch_secs(&state);
    let Ok(epoch_end) = check_export_access(&state, &pctx.tenant_ctx, now_end) else {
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
    let mut preview_rows: Vec<Value> = Vec::new();
    let mut sheet_rows: Vec<Vec<XlsxCell>> = Vec::new();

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
            // Strictly masked projection: zero subject_id, zero full SNILS hash, zero ciphertext.
            let masked_label = format!("Сотрудник {}", tail_mask(pid, 4));
            let dept_label = if dept.is_empty() {
                "Общий контур"
            } else {
                dept
            };
            let masked_id = tail_mask(opt_str(person, "snilsBlindIdx"), 4);
            preview_rows.push(json!({
                "employeeId": pid,
                "maskedLabel": masked_label,
                "departmentLabel": dept_label,
                "maskedIdentifier": masked_id,
            }));
            sheet_rows.push(vec![
                XlsxCell::Text {
                    value: pid.to_owned(),
                },
                XlsxCell::Text {
                    value: masked_label,
                },
                XlsxCell::Text {
                    value: dept_label.to_owned(),
                },
                XlsxCell::Text { value: masked_id },
            ]);
        }
    }

    let headers: Vec<String> = ALLOWED_COLUMNS.iter().map(|s| (*s).to_owned()).collect();
    let xlsx_bytes = match write_xlsx_constant_memory("Employees", &headers, &sheet_rows, None) {
        Ok(b) => b,
        Err(_) => {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.render.export_failed",
                    "Failed to generate masked XLSX export",
                )
                .with_status(500)
                .with_correlation_id(corr),
            );
        }
    };
    let sha256_hex = hex::encode(Sha256::digest(&xlsx_bytes));
    let Ok(export_id) = PrefixedUlid::generate("exp") else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "Failed to allocate export identifier",
            )
            .with_status(500)
            .with_correlation_id(corr),
        );
    };
    let export_id_str = export_id.to_string();
    let row_count = preview_rows.len();

    let Ok(mut reg) = export_registry().lock() else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "Export registry unavailable",
            )
            .with_status(503)
            .with_correlation_id(corr),
        );
    };
    reg.insert(
        export_id_str.clone(),
        ExportRecord {
            org_id: ctx.org_id.as_str().to_owned(),
            actor_id: ctx.actor_id.as_str().to_owned(),
            policy_epoch: epoch_end,
            revoked: false,
            sha256_hex: sha256_hex.clone(),
            bytes: xlsx_bytes,
            download_count: 0,
        },
    );

    jcs_json_response(
        StatusCode::CREATED,
        &json!({
            "exportId": export_id_str,
            "orgId": ctx.org_id.as_str(),
            "downloadUrl": format!("/api/v1/hr/employees/export/{export_id_str}"),
            "revokeUrl": format!("/api/v1/hr/employees/export/{export_id_str}/revoke"),
            "permissionsVersion": format!("p{epoch_end}"),
            "contentType": XLSX_MIME,
            "sha256": sha256_hex,
            "columns": ALLOWED_COLUMNS,
            "rowCount": row_count,
            "previewRows": preview_rows,
            "revoked": false,
            "alreadyIssuedCount": 0,
        }),
        &no_store(),
    )
}

/// Download a previously issued masked `.xlsx` export only if permissions and link remain valid.
pub(super) async fn handle_download_export(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    AxumPath(export_id): AxumPath<String>,
) -> Response<Body> {
    let corr = pctx.tenant_ctx.correlation_id.to_string();
    let now = current_epoch_secs(&state);
    let epoch_now = match check_export_access(&state, &pctx.tenant_ctx, now) {
        Ok(v) => v,
        Err(p) => return jcs_problem_response(&p.with_correlation_id(corr)),
    };

    let Ok(mut reg) = export_registry().lock() else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "Export registry unavailable",
            )
            .with_status(503)
            .with_correlation_id(corr),
        );
    };
    let Some(rec) = reg.get_mut(&export_id) else {
        return jcs_problem_response(
            &ProblemDetails::from_code("aifina.resource.not_found", "Export link not found")
                .with_status(404)
                .with_correlation_id(corr),
        );
    };
    if rec.org_id != pctx.tenant_ctx.org_id.as_str()
        || rec.actor_id != pctx.tenant_ctx.actor_id.as_str()
    {
        return jcs_problem_response(&denied().with_correlation_id(corr));
    }
    if rec.revoked {
        return jcs_problem_response(&link_revoked().with_correlation_id(corr));
    }
    if rec.policy_epoch != epoch_now {
        return jcs_problem_response(&denied().with_correlation_id(corr));
    }
    rec.download_count = rec.download_count.saturating_add(1);
    let count = rec.download_count;
    let sha = rec.sha256_hex.clone();
    let bytes = rec.bytes.clone();

    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", XLSX_MIME)
        .header("cache-control", "private, no-store")
        .header("x-content-type-options", "nosniff")
        .header("x-export-sha256", sha)
        .header("x-export-download-count", count.to_string())
        .header(
            "content-disposition",
            format!("attachment; filename=\"employees-{export_id}.xlsx\""),
        )
        .body(Body::from(bytes))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

/// Explicitly revoke an issued HR export download link.
pub(super) async fn handle_revoke_export(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    AxumPath(export_id): AxumPath<String>,
) -> Response<Body> {
    let corr = pctx.tenant_ctx.correlation_id.to_string();
    let now = current_epoch_secs(&state);
    if let Err(p) = check_export_access(&state, &pctx.tenant_ctx, now) {
        return jcs_problem_response(&p.with_correlation_id(corr));
    }
    let Ok(mut reg) = export_registry().lock() else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "Export registry unavailable",
            )
            .with_status(503)
            .with_correlation_id(corr),
        );
    };
    let Some(rec) = reg.get_mut(&export_id) else {
        return jcs_problem_response(
            &ProblemDetails::from_code("aifina.resource.not_found", "Export link not found")
                .with_status(404)
                .with_correlation_id(corr),
        );
    };
    if rec.org_id != pctx.tenant_ctx.org_id.as_str()
        || rec.actor_id != pctx.tenant_ctx.actor_id.as_str()
    {
        return jcs_problem_response(&denied().with_correlation_id(corr));
    }
    rec.revoked = true;
    let issued_before = rec.download_count;
    jcs_json_response(
        StatusCode::OK,
        &json!({
            "exportId": export_id,
            "revoked": true,
            "issuedDownloadsBeforeRevoke": issued_before,
        }),
        &no_store(),
    )
}
