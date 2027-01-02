//! Authorized, idempotent document lifecycle operations backed by the SDK engine.
#![forbid(unsafe_code)]

use std::sync::Arc;

use aifina_core::{DocumentId, ProblemDetails};
use aifina_sdk::aifina_sdk_metadata::ObjectOperation;
use aifina_store_sqlite::sdk_adapters::doc_cas;
use axum::Router;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{MethodRouter, post};

use super::sdk_extensions::{
    ResolvedEntity, apply_fls_to_map, check_object_op, find_entity, not_found_entity,
    permission_for, resolve_snapshot, run_cas_mutation,
};
use crate::middleware::PipelineRequestContext;
use crate::router::ApiState;

#[derive(Clone, Copy)]
enum Action {
    Validate,
    Post,
    Unpost,
}

impl Action {
    fn permission(self) -> ObjectOperation {
        match self {
            Self::Validate => ObjectOperation::Update,
            Self::Post => ObjectOperation::Post,
            Self::Unpost => ObjectOperation::Unpost,
        }
    }

    fn endpoint(self) -> MethodRouter<Arc<ApiState>> {
        post(move |state, ctx, path| transition(state, ctx, path, self))
    }
}

pub(super) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(
            "/api/v1/sdk/documents/{doc_key}/{id}/validate",
            Action::Validate.endpoint(),
        )
        .route(
            "/api/v1/sdk/documents/{doc_key}/{id}/post",
            Action::Post.endpoint(),
        )
        .route(
            "/api/v1/sdk/documents/{doc_key}/{id}/unpost",
            Action::Unpost.endpoint(),
        )
}

async fn transition(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path((doc_key, id)): Path<(String, String)>,
    action: Action,
) -> Response {
    let bundle = state.sdk_runtime.host.metadata_snapshot().bundle;
    let Some(entity @ ResolvedEntity::Document(_)) = find_entity(&bundle, &doc_key) else {
        return not_found_entity(&doc_key);
    };
    run_cas_mutation(Arc::clone(&state), &ctx, || async {
        let snapshot = resolve_snapshot(&state, &ctx).await?;
        check_object_op(&state, &entity, &doc_key, action.permission(), &snapshot)?;
        if ctx.parsed_body.get("accumulationDeltas").is_some() {
            return Err(ProblemDetails::from_code(
                "aifina.validation.client_movements_forbidden",
                "Only server-side posting hooks may supply accumulationDeltas",
            )
            .with_status(400));
        }
        let version = doc_cas::expected_version(&ctx.parsed_body)?;
        let doc_id: DocumentId = id.parse().map_err(|e: aifina_core::UlidError| {
            ProblemDetails::from_code("aifina.validation.invalid_id", e.to_string())
                .with_status(400)
        })?;
        let claim = ctx.idempotency_claim.as_ref().ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.idempotency.key_missing",
                "Missing Idempotency-Key header",
            )
            .with_status(400)
        })?;
        let engine = state
            .sdk_runtime
            .host
            .lifecycle_engine()?
            .with_expected_doc_kind(&doc_key);
        let perm = permission_for(&state, &doc_key);
        let tenant = &ctx.tenant_ctx;
        let mut result = match action {
            Action::Validate => {
                serde_json::to_value(engine.validate_document(tenant, &doc_id, version).await?)
            }
            Action::Post => serde_json::to_value(
                engine
                    .post_document(tenant, &doc_id, version, &claim.idempotency_key)
                    .await?,
            ),
            Action::Unpost => {
                let date = doc_cas::required_date(ctx.parsed_body.get("reversalDate"))?;
                serde_json::to_value(
                    engine
                        .reverse_document(tenant, &doc_id, version, date, &claim.idempotency_key)
                        .await?,
                )
            }
        }
        .map_err(|e| ProblemDetails::from_code("aifina.sdk.encode", e.to_string()))?;
        redact_document_value(&mut result, perm.as_ref(), &snapshot);
        Ok((StatusCode::OK, result))
    })
    .await
}

fn redact_document_value(
    value: &mut serde_json::Value,
    perm: Option<&aifina_sdk::aifina_sdk_metadata::ObjectPermissionSpec>,
    snapshot: &erp_sdk_authz::ScopePolicySnapshot,
) {
    let doc = if value.get("document").is_some() {
        value.get_mut("document")
    } else {
        Some(value)
    };
    let Some(doc) = doc else { return };
    if let Some(header) = doc
        .get_mut("header")
        .and_then(serde_json::Value::as_object_mut)
    {
        apply_fls_to_map(header, perm, snapshot);
    }
    if let Some(lines) = doc
        .get_mut("lines")
        .and_then(serde_json::Value::as_array_mut)
    {
        for line in lines {
            if let Some(obj) = line.as_object_mut() {
                apply_fls_to_map(obj, perm, snapshot);
            }
        }
    }
}
