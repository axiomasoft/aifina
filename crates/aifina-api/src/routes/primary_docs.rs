//! Authenticated primary-document commands, projection and immutable statutory artifacts.
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command, serve_artifact},
    wire::jcs_problem_response,
};
use aifina_core::{DocumentId, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_docs::{commands::GET, storage};

use aifina_ports::QueryRequest;
use aifina_render::StampMode;
use axum::{
    Router,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::post,
};

use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

#[path = "primary_docs_handoff.rs"]
mod handoff;

const MANIFEST: &str = "/api/v1/docs/archive/{docId}/manifest";
const SEAL: &str = "/api/v1/docs/archive/{docId}/seal";
const ROOT: &str = "/api/v1/docs/primary";
const INTAKE: &str = "/api/v1/docs/ocr/intake";
const DRAFT: &str = "/api/v1/docs/ocr/drafts/{docId}";
const VERIFIED_DRAFT: &str = "/api/v1/docs/ocr/drafts/{docId}/verified";
const CONFIRM_FIELD: &str = "/api/v1/docs/ocr/drafts/{docId}/confirm-field";
const REPLACE_SOURCE: &str = "/api/v1/docs/ocr/drafts/{docId}/replace-source";
const OCR_ATTEMPT: &str = "/api/v1/docs/ocr/attempts/{attemptKey}";
const PAIR_RESOLVE: &str = "/api/v1/docs/ocr/pairs/resolve";
const PAIR_RESOLUTION: &str = "/api/v1/docs/ocr/pairs/resolution";
const ONE: &str = "/api/v1/docs/primary/{docId}";
const HANDOFF: &str = "/api/v1/docs/primary/{docId}/handoff";
const HANDOFF_RETURN: &str = "/api/v1/docs/primary/{docId}/handoff/return";
const POST: &str = "/api/v1/docs/primary/{docId}/post";
const RENDER: &str = "/api/v1/docs/primary/{docId}/render-pdf";
fn bad(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string()).with_status(422)
}
fn document_query(key: &str, id: &str) -> QueryRequest {
    QueryRequest {
        view_key: key.into(),
        filters: json!({"id": id}),
        cursor: None,
        limit: 1,
    }
}
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .merge(super::migration::router())
        .route(
            super::migration_ingest::PATH,
            post(super::migration_ingest::ingest),
        )
        .route(MANIFEST, axum::routing::get(manifest))
        .route(SEAL, post(seal))
        .route(INTAKE, post(intake))
        .route(DRAFT, axum::routing::get(draft))
        .route(VERIFIED_DRAFT, axum::routing::get(verified_draft))
        .route(CONFIRM_FIELD, post(confirm_field))
        .route(REPLACE_SOURCE, post(replace_source))
        .route(OCR_ATTEMPT, axum::routing::get(ocr_attempt))
        .route(PAIR_RESOLVE, post(resolve_pair))
        .route(PAIR_RESOLUTION, axum::routing::get(pair_resolution))
        .route(ROOT, post(create))
        .route(ONE, axum::routing::get(get))
        .route(HANDOFF, post(handoff::submit).get(handoff::get_handoff))
        .route(HANDOFF_RETURN, post(handoff::return_revision))
        .route(POST, post(post_doc))
        .route(RENDER, post(render))
}
pub(crate) fn admit(
    s: &ApiState,
    ctx: &TenantCtx,
    method: &str,
    template: &str,
    path: &str,
    body: &mut Value,
    now: i64,
) -> Result<(), ProblemDetails> {
    let ability = match (method, template) {
        (_, super::ukep::PREPARE | super::ukep::SUBMIT) => {
            aifina_store_sqlite::engines::ukep::SUBMIT
        }
        (_, super::ukep::VALIDATE) => "edo.mchd.manage",
        (
            _,
            super::ukep::MANDATES
            | super::ukep::SIGNATURES
            | super::edo::LIST
            | super::edo::DELIVERIES
            | super::edo::DELIVERY
            | super::edo::HISTORY,
        ) => "edo.envelope.read",
        (_, super::edo::SYNC | super::edo::REPLY) => "edo.envelope.stage_reply",
        (
            _,
            super::migration::CONFIRM
            | super::migration::OPEN
            | super::migration::SYNC
            | super::migration::REPORT
            | super::migration::DIFF
            | super::migration::SCREEN
            | super::migration_ingest::PATH,
        ) => aifina_migration::ingest::staging::ABILITY,
        (_, ROOT | INTAKE | CONFIRM_FIELD | REPLACE_SOURCE | PAIR_RESOLVE) | ("POST", HANDOFF) => {
            "doc.primary.draft"
        }
        ("GET", HANDOFF)
        | (_, ONE | RENDER | DRAFT | VERIFIED_DRAFT | OCR_ATTEMPT | PAIR_RESOLUTION) => {
            "doc.primary.read"
        }
        (_, POST | SEAL | HANDOFF_RETURN) => "doc.primary.post",
        (_, MANIFEST) => aifina_store_sqlite::engines::archive::EXPORT,
        _ => return Ok(()),
    };
    if let Some(p) = s
        .authz
        .evaluate_and_record_trace(ctx, ability, &Default::default(), now)?
        .1
    {
        return Err(p);
    }
    if matches!(
        (method, template),
        (
            _,
            POST | SEAL | HANDOFF_RETURN | CONFIRM_FIELD | REPLACE_SOURCE
        ) | ("POST", HANDOFF)
            | (
                _,
                super::edo::REPLY | super::ukep::PREPARE | super::ukep::SUBMIT
            )
    ) {
        let field = match template {
            POST | SEAL | HANDOFF | HANDOFF_RETURN => "docId",
            CONFIRM_FIELD | REPLACE_SOURCE => "draftId",
            _ => "envelopeId",
        };
        let seg_idx = if template == HANDOFF_RETURN { 2 } else { 1 };
        let id = DocumentId::parse(path.split('/').rev().nth(seg_idx).unwrap_or_default())
            .map_err(bad)?;
        let obj = body
            .as_object_mut()
            .ok_or_else(|| bad("expected command object"))?;
        if obj
            .insert(field.into(), json!(id))
            .is_some_and(|v| v != json!(id))
        {
            return Err(bad("document identity conflicts with path"));
        }
    }
    Ok(())
}
#[utoipa::path(post,path="/api/v1/docs/primary", operation_id="primary_doc_create",tag="primary-docs",request_body(content=Object,description="directionId, document and optional immutable renderData"),params(("Idempotency-Key"=String,Header)),responses((status=201,description="Draft and primary graph saved")))]
pub(crate) async fn create(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        storage::CREATE,
        StatusCode::CREATED,
        |v| json!({"aggregateId":v["document"]["header"]["id"]}),
    )
    .await
}
#[utoipa::path(get,path="/api/v1/docs/primary/{docId}",tag="primary-docs",params(("docId"=String,Path)),responses((status=200,description="Primary document, ordered lines, marks and advance references")))]
pub(crate) async fn get(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path(id): Path<String>,
) -> Response {
    use aifina_ports::SemanticQuery;
    let repo = aifina_docs::transaction::CqrsRepository {
        commands: s.command_bus.as_ref(),
        queries: s.semantic_query.as_ref(),
    };
    super::personas::query_response(
        &c,
        aifina_docs::commands::PrimaryDocHandlers(repo)
            .execute(&c.tenant_ctx, document_query(GET, &id))
            .await,
    )
}
#[utoipa::path(post,path="/api/v1/docs/primary/{docId}/post",tag="primary-docs",request_body(content=Object,description="expectedDraftRevision and resources keyed by primary line ID"),params(("docId"=String,Path),("Idempotency-Key"=String,Header)),responses((status=200,description="Posted and numbered inside the receipt transaction")))]
pub(crate) async fn post_doc(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        storage::POST,
        StatusCode::OK,
        |v| json!({"aggregateId":v["docId"]}),
    )
    .await
}
#[utoipa::path(post,path="/api/v1/docs/primary/{docId}/render-pdf",tag="primary-docs",request_body(content=Object,description="Optional stampMode"),params(("docId"=String,Path),("Idempotency-Key"=String,Header)),responses((status=200,description="Archival PDF with immutable source for electronic forms",content_type="application/pdf")))]
pub(crate) async fn render(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let page = s
            .semantic_query
            .execute(&c.tenant_ctx, document_query(storage::PRINT, &id))
            .await?;
        let stamp = c
            .parsed_body
            .get("stampMode")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(bad)?
            .unwrap_or(StampMode::None);
        let projection = canonicalize_jcs_string(&page.data).map_err(bad)?;
        aifina_store_sqlite::engines::primary_print::render_saved(&projection, stamp)
            .await
            .map(|p| p.pdf_bytes)
    }
    .await;
    match result {
        Ok(bytes) => serve_artifact(s, headers, c, bytes, "application/pdf").await,
        Err(p) => jcs_problem_response(&p),
    }
}

#[utoipa::path(post,path="/api/v1/docs/ocr/intake",tag="primary-docs",request_body(content=Object,description="Immutable custody blobRef and optional supplierPartyId"),params(("Idempotency-Key"=String,Header)),responses((status=201,description="Draft identity and SHA-256 confirmation facts hash")))]
pub(crate) async fn intake(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    let ctx = c.tenant_ctx.clone();
    let bus = s.command_bus.clone();
    aifina_store_sqlite::engines::ocr::audited(
        bus.as_ref(),
        &ctx,
        dispatch_idempotent_command(
            s,
            c,
            aifina_store_sqlite::engines::ocr::INTAKE,
            StatusCode::CREATED,
            |_| json!({}),
        ),
    )
    .await
    .unwrap_or_else(|e| jcs_problem_response(&e))
}
#[utoipa::path(get,path="/api/v1/docs/ocr/drafts/{docId}",tag="primary-docs",params(("docId"=String,Path)),responses((status=200,description="Organization-scoped OCR draft and confirmation facts")))]
pub(crate) async fn draft(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path(id): Path<String>,
) -> Response {
    super::personas::execute_query_view(
        s,
        c,
        aifina_store_sqlite::engines::ocr::GET,
        json!({"id":id}),
    )
    .await
}

#[utoipa::path(get,path="/api/v1/docs/ocr/drafts/{docId}/verified",tag="primary-docs",params(("docId"=String,Path)),responses((status=200,description="Author-verified OCR field overlays and latest OCR proposal history")))]
pub(crate) async fn verified_draft(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path(id): Path<String>,
) -> Response {
    super::personas::execute_query_view(
        s,
        c,
        aifina_store_sqlite::engines::ocr::GET_VERIFIED_DRAFT,
        json!({"id":id}),
    )
    .await
}

#[utoipa::path(post,path="/api/v1/docs/ocr/drafts/{docId}/confirm-field",tag="primary-docs",request_body(content=Object,description="expectedRevision, fieldName, page, proposedValue, confirmedValue"),params(("docId"=String,Path),("Idempotency-Key"=String,Header)),responses((status=200,description="Verified OCR draft snapshot"),(status=409,description="Stale revision conflict with pending unaccepted edit")))]
pub(crate) async fn confirm_field(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        aifina_store_sqlite::engines::ocr::CONFIRM_FIELD,
        StatusCode::OK,
        |v| json!({"aggregateId":v["draftId"]}),
    )
    .await
}

#[utoipa::path(post,path="/api/v1/docs/ocr/drafts/{docId}/replace-source",tag="primary-docs",request_body(content=Object,description="expectedRevision, newBlobRef, newMimeType, newFileName, newSizeBytes"),params(("docId"=String,Path),("Idempotency-Key"=String,Header)),responses((status=200,description="Updated OCR draft after replacing unreadable source")))]
pub(crate) async fn replace_source(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        aifina_store_sqlite::engines::ocr::REPLACE_SOURCE,
        StatusCode::OK,
        |v| json!({"aggregateId":v["draftId"]}),
    )
    .await
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AttemptQuery {
    #[serde(default)]
    client_contract_version: Option<String>,
}

#[utoipa::path(get,path="/api/v1/docs/ocr/attempts/{attemptKey}",tag="primary-docs",params(("attemptKey"=String,Path),("clientContractVersion"=Option<String>,Query)),responses((status=200,description="Recover OCR attempt status under active permissions")))]
pub(crate) async fn ocr_attempt(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path(attempt_key): Path<String>,
    Query(q): Query<AttemptQuery>,
) -> Response {
    let mut filters = json!({"attemptKey": attempt_key});
    if let Some(ver) = q.client_contract_version {
        filters["clientContractVersion"] = json!(ver);
    }
    super::personas::execute_query_view(
        s,
        c,
        aifina_store_sqlite::engines::ocr::GET_ATTEMPT,
        filters,
    )
    .await
}

#[utoipa::path(post,path="/api/v1/docs/ocr/pairs/resolve",tag="primary-docs",request_body(content=Object,description="Manual scan/EDO pair resolution"),params(("Idempotency-Key"=String,Header)),responses((status=200,description="Recorded manual pair resolution"),(status=409,description="Conflicting pair resolution")))]
pub(crate) async fn resolve_pair(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        aifina_store_sqlite::engines::ocr::RESOLVE_PAIR,
        StatusCode::OK,
        |v| json!({"aggregateId":v["existingDocumentId"]}),
    )
    .await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PairResolutionQuery {
    existing_document_id: String,
    candidate_document_id: String,
}

#[utoipa::path(get,path="/api/v1/docs/ocr/pairs/resolution",tag="primary-docs",params(("existingDocumentId"=String,Query),("candidateDocumentId"=String,Query)),responses((status=200,description="Authorized manual scan/EDO pair resolution")))]
pub(crate) async fn pair_resolution(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Query(q): Query<PairResolutionQuery>,
) -> Response {
    super::personas::execute_query_view(
        s,
        c,
        aifina_store_sqlite::engines::ocr::GET_PAIR_RESOLUTION,
        json!({
            "existingDocumentId": q.existing_document_id,
            "candidateDocumentId": q.candidate_document_id,
        }),
    )
    .await
}

#[utoipa::path(get,path="/api/v1/docs/archive/{docId}/manifest",tag="primary-docs",params(("docId"=String,Path)),responses((status=200,description="Sealed archive manifest")))]
pub(crate) async fn manifest(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path(id): Path<String>,
) -> Response {
    super::personas::execute_query_view(
        s,
        c,
        aifina_store_sqlite::engines::archive::MANIFEST,
        json!({"id":id}),
    )
    .await
}
#[utoipa::path(post,path="/api/v1/docs/archive/{docId}/seal",tag="primary-docs",params(("docId"=String,Path),("Idempotency-Key"=String,Header)),request_body=Object,responses((status=201,description="Original and signature sealed"),(status=423,description="Active archive hold")))]
pub(crate) async fn seal(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        aifina_store_sqlite::engines::archive::SEAL,
        StatusCode::CREATED,
        |v| json!({"aggregateId":v["docId"]}),
    )
    .await
}
