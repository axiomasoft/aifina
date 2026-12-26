//! Authenticated primary-document commands, projection and immutable statutory artifacts.
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command, serve_artifact},
    wire::jcs_problem_response,
};
use aifina_core::{DocumentId, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_docs::storage;

use aifina_ports::QueryRequest;
use aifina_render::StampMode;
use axum::{
    Router,
    extract::{Extension, Path, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::post,
};

use serde_json::{Value, json};
use std::sync::Arc;

const MANIFEST: &str = "/api/v1/docs/archive/{docId}/manifest";
const SEAL: &str = "/api/v1/docs/archive/{docId}/seal";
const ROOT: &str = "/api/v1/docs/primary";
const INTAKE: &str = "/api/v1/docs/ocr/intake";
const DRAFT: &str = "/api/v1/docs/ocr/drafts/{docId}";
const ONE: &str = "/api/v1/docs/primary/{docId}";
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
        .route(ROOT, post(create))
        .route(ONE, axum::routing::get(get))
        .route(POST, post(post_doc))
        .route(RENDER, post(render))
}
pub(crate) fn admit(
    s: &ApiState,
    ctx: &TenantCtx,
    template: &str,
    path: &str,
    body: &mut Value,
    now: i64,
) -> Result<(), ProblemDetails> {
    let ability = match template {
        super::ukep::PREPARE | super::ukep::SUBMIT => aifina_store_sqlite::engines::ukep::SUBMIT,
        super::ukep::VALIDATE => "edo.mchd.manage",
        super::ukep::MANDATES
        | super::ukep::SIGNATURES
        | super::edo::LIST
        | super::edo::DELIVERIES
        | super::edo::DELIVERY
        | super::edo::HISTORY => "edo.envelope.read",
        super::edo::SYNC | super::edo::REPLY => "edo.envelope.stage_reply",
        super::migration::CONFIRM
        | super::migration::OPEN
        | super::migration::SYNC
        | super::migration::REPORT
        | super::migration::DIFF
        | super::migration::SCREEN
        | super::migration_ingest::PATH => aifina_migration::ingest::staging::ABILITY,
        ROOT | INTAKE => "doc.primary.draft",
        ONE | RENDER | DRAFT => "doc.primary.read",
        POST | SEAL => "doc.primary.post",
        MANIFEST => aifina_store_sqlite::engines::archive::EXPORT,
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
        template,
        POST | SEAL | super::edo::REPLY | super::ukep::PREPARE | super::ukep::SUBMIT
    ) {
        let field = if matches!(template, POST | SEAL) {
            "docId"
        } else {
            "envelopeId"
        };
        let id =
            DocumentId::parse(path.split('/').rev().nth(1).unwrap_or_default()).map_err(bad)?;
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
    let result = s
        .semantic_query
        .execute(&c.tenant_ctx, document_query(storage::PRINT, &id))
        .await
        .map(|mut page| {
            if let Some(mut doc) = page.data.get_mut("document").map(Value::take) {
                if let (Some(doc_obj), Some(ext_obj)) = (
                    doc.as_object_mut(),
                    page.data.get("renderData").and_then(Value::as_object),
                ) {
                    let mut projected = serde_json::Map::new();
                    if let Some(res) = ext_obj.get("resources").filter(|v| v.is_object()) {
                        projected.insert("resources".into(), res.clone());
                    }
                    if let Some(seller) = ext_obj.get("sellerTitle").filter(|v| v.is_object()) {
                        projected.insert("sellerTitle".into(), seller.clone());
                    }
                    if !projected.is_empty() {
                        doc_obj.insert("ext".into(), Value::Object(projected));
                    }
                }
                page.data = doc;
            }
            page
        });
    super::personas::query_response(&c, result)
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
