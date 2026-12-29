//! HTTP endpoints exposing the dogfooded `aifina-sdk` module, navigation, UI slot,
//! compiled UI form, and compiled Dual-DB DDL registries.

use std::sync::Arc;

use aifina_core::ProblemDetails;
use aifina_schema_gen::metadata_compiler::compile_metadata_to_tables;
use aifina_studio::application::metadata_ui_compiler::compile_bundle_ui;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::{Router, body::Body};
use erp_sdk_authz::PolicySnapshotProvider;

use crate::middleware::PipelineRequestContext;
use crate::router::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response};

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/sdk/modules", get(list_modules))
        .route("/api/v1/sdk/metadata", get(get_metadata))
        .route("/api/v1/sdk/ui/navigation", get(get_navigation))
        .route("/api/v1/sdk/ui/slots/{slot_id}", get(get_slot))
        .route("/api/v1/sdk/ui/forms/{entity_key}", get(get_compiled_form))
        .route("/api/v1/sdk/schema/ddl", get(get_compiled_ddl))
}

async fn get_metadata(State(s): State<Arc<ApiState>>) -> Response<Body> {
    let snapshot = s.sdk_runtime.host.metadata_snapshot();
    jcs_json_response(StatusCode::OK, &snapshot, &[])
}

async fn list_modules(State(s): State<Arc<ApiState>>) -> Response<Body> {
    let payload = serde_json::json!({
        "modules": s.sdk_runtime.host.health_report(),
        "services": s.sdk_runtime.host.services().diagnostics(),
    });
    jcs_json_response(StatusCode::OK, &payload, &[])
}

async fn get_navigation(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let snapshot = match s
        .sdk_runtime
        .policy_resolver
        .resolve_snapshot(&ctx.tenant_ctx)
        .await
    {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    let nav = s
        .sdk_runtime
        .host
        .ui_registry()
        .resolve_navigation(&ctx.tenant_ctx, &snapshot);
    jcs_json_response(StatusCode::OK, &nav, &[])
}

async fn get_slot(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(slot_id): Path<String>,
) -> Response<Body> {
    if let Err(err) = aifina_core::ui_ext::validate_slot_id(&slot_id) {
        return jcs_problem_response(
            &ProblemDetails::from_code("aifina.validation.invalid_payload", err.detail)
                .with_status(400),
        );
    }
    let snapshot = match s
        .sdk_runtime
        .policy_resolver
        .resolve_snapshot(&ctx.tenant_ctx)
        .await
    {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    let contributions =
        s.sdk_runtime
            .host
            .ui_registry()
            .resolve_slot(&slot_id, &ctx.tenant_ctx, &snapshot);
    let payload = serde_json::json!({
        "slotId": slot_id,
        "contributions": contributions,
    });
    jcs_json_response(StatusCode::OK, &payload, &[])
}

async fn get_compiled_form(
    State(s): State<Arc<ApiState>>,
    Path(entity_key): Path<String>,
) -> Response<Body> {
    let snapshot = s.sdk_runtime.host.metadata_snapshot();
    let compiled = match compile_bundle_ui(&snapshot.bundle, &[], &[]) {
        Ok(list) => list,
        Err(err) => return jcs_problem_response(&err),
    };
    let Some(artifact) = compiled.into_iter().find(|a| a.entity_key == entity_key) else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.sdk.form_not_found",
                format!("no compiled UI form found for entity `{entity_key}`"),
            )
            .with_status(404),
        );
    };
    let payload = serde_json::json!({
        "entityKey": artifact.entity_key,
        "schemaId": artifact.schema_id,
        "sectionCount": artifact.section_count,
        "controlCount": artifact.control_count,
        "schema": artifact.schema,
    });
    jcs_json_response(StatusCode::OK, &payload, &[])
}

async fn get_compiled_ddl(State(s): State<Arc<ApiState>>) -> Response<Body> {
    let snapshot = s.sdk_runtime.host.metadata_snapshot();
    let tables = match compile_metadata_to_tables(&snapshot.bundle) {
        Ok(t) => t,
        Err(err) => {
            return jcs_problem_response(
                &ProblemDetails::from_code("aifina.sdk.ddl_compile_failed", err.to_string())
                    .with_status(500),
            );
        }
    };
    let mut rendered = Vec::with_capacity(tables.len());
    for t in tables {
        let pg = match t.render_pg19_sql() {
            Ok(sql) => sql,
            Err(err) => {
                return jcs_problem_response(
                    &ProblemDetails::from_code("aifina.sdk.ddl_pg_failed", err.to_string())
                        .with_status(500),
                );
            }
        };
        let sqlite = match t.render_sqlite_strict_sql() {
            Ok(sql) => sql,
            Err(err) => {
                return jcs_problem_response(
                    &ProblemDetails::from_code("aifina.sdk.ddl_sqlite_failed", err.to_string())
                        .with_status(500),
                );
            }
        };
        rendered.push(serde_json::json!({
            "entityKey": t.entity_key,
            "tableName": t.physical_name,
            "pg19Sql": pg,
            "sqliteStrictSql": sqlite,
        }));
    }
    let payload = serde_json::json!({
        "tableCount": rendered.len(),
        "tables": rendered,
    });
    jcs_json_response(StatusCode::OK, &payload, &[])
}
