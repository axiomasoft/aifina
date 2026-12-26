//! Verified, version-bound, zero-cache F1 PDF streaming handler (`C20a`, `Z265`).
//!
//! Never discloses raw `vault://` references, QR payloads, or document bytes on failure.
use crate::{
    ApiState,
    middleware::{
        PipelineRequestContext, authentication::wire::VerifiedF1Read, current_epoch_secs,
    },
    routes::sibling_deals::execute_deal_query,
    wire::jcs_problem_response,
};
use aifina_bridges::sibling::{deal, denied, uuid_v7};
use aifina_core::{DocumentId, ProblemDetails, TenantCtx};
use aifina_ports::CustodyBlobRef;
use axum::{
    body::Body,
    extract::{Extension, Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    response::Response,
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

const ARCHIVE_ABILITY: &str = aifina_store_sqlite::engines::archive::EXPORT;
const NO_STORE_VALUE: &str = "no-store, no-cache, must-revalidate, private";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PdfQuery {
    revision: Option<String>,
    snapshot: Option<String>,
}

fn no_store_error(prob: &ProblemDetails) -> Response {
    let mut resp = jcs_problem_response(prob);
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(NO_STORE_VALUE),
    );
    resp.headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    resp
}

pub(crate) fn admit_pdf(
    state: &ApiState,
    ctx: &TenantCtx,
    method: &str,
    path: &str,
    now: i64,
    f1_read: Option<&VerifiedF1Read>,
) -> Result<(), ProblemDetails> {
    if f1_read.is_none_or(|f1| f1.operation != "deals.invoices.pdf") || method != "GET" {
        return Err(denied().with_hint("F1 delegated PDF seam requires F1 profile."));
    }
    if state
        .authz
        .evaluate_and_record_trace(ctx, "doc.primary.read", &Default::default(), now)?
        .1
        .is_some()
    {
        return Err(deal::forbidden_invoice_pdf_access());
    }
    if state
        .authz
        .evaluate_and_record_trace(ctx, ARCHIVE_ABILITY, &Default::default(), now)?
        .1
        .is_some()
    {
        return Err(deal::forbidden_invoice_pdf_access());
    }
    let mut segments = path.split('/').rev();
    if segments.next() != Some("pdf") {
        return Err(deal::hidden());
    }
    let invoice_id = segments.next().ok_or_else(deal::hidden)?;
    if segments.next() != Some("invoices") {
        return Err(deal::hidden());
    }
    let deal_id = segments.next().ok_or_else(deal::hidden)?;
    uuid_v7(deal_id).map_err(|_| deal::hidden())?;
    DocumentId::parse(invoice_id).map_err(|_| deal::hidden())?;
    Ok(())
}

fn check_pdf_abilities(state: &ApiState, ctx: &TenantCtx, now: i64) -> Result<(), ProblemDetails> {
    for ability in ["doc.primary.read", ARCHIVE_ABILITY] {
        if state
            .authz
            .evaluate_and_record_trace(ctx, ability, &Default::default(), now)?
            .1
            .is_some()
        {
            return Err(deal::forbidden_invoice_pdf_access());
        }
    }
    Ok(())
}

async fn resolve_pdf_binding(
    state: &ApiState,
    ctx: &TenantCtx,
    deal_uuid: &str,
    invoice_id: &DocumentId,
    f1: &VerifiedF1Read,
    query: &PdfQuery,
) -> Result<deal::InvoicePdfBinding, ProblemDetails> {
    let mut filters = json!({
        "dealUuid": deal_uuid,
        "invoiceId": invoice_id.as_str(),
        "mappingVersion": f1.binding.mapping_version,
        "assignmentEpoch": f1.binding.assignment_epoch,
    });
    if let Some(rev) = query.revision.as_deref() {
        filters["revision"] = json!(rev);
    }
    if let Some(snap) = query.snapshot.as_deref() {
        filters["snapshot"] = json!(snap);
    }
    let page = execute_deal_query(state, ctx, deal::PDF, filters, None, 1).await?;
    let binding: deal::InvoicePdfBinding = serde_json::from_value(page.data)
        .map_err(|_| deal::pdf_unavailable("invalid PDF binding projection"))?;
    let digest = deal::validate_canonical_vault_blob_ref(&binding.blob_ref)?;
    if binding.org_id != ctx.org_id
        || binding.invoice_id != *invoice_id
        || binding.sha256_hex != digest
    {
        return Err(deal::hidden());
    }
    deal::validate_pdf_filename(&binding.filename)?;
    Ok(binding)
}

#[utoipa::path(
    get,
    path = "/api/v1/seams/sibling/deals/{dealUuid}/invoices/{invoiceId}/pdf",
    operation_id = "sibling_get_deal_invoice_pdf",
    tag = "sibling",
    security(("siblingToken" = [])),
    params(
        ("dealUuid" = String, Path),
        ("invoiceId" = String, Path),
        ("revision" = Option<String>, Query),
        ("snapshot" = Option<String>, Query)
    ),
    responses(
        (status = 200, description = "Verified non-cached invoice PDF stream", content_type = "application/pdf"),
        (status = 403, description = "Missing doc.primary.read, doc.archive.export_93nk, or revoked grant"),
        (status = 404, description = "Unknown deal, invoice, or missing PDF attachment"),
        (status = 409, description = "Stale revision/snapshot, ambiguous artifact, or integrity mismatch"),
        (status = 413, description = "PDF exceeds configured installation size limit"),
        (status = 422, description = "Unsupported query parameters (client URLs forbidden)"),
        (status = 502, description = "Invalid PDF format"),
        (status = 503, description = "PDF path disabled, size limit unknown, or custody unavailable")
    )
)]
pub(crate) async fn get_invoice_pdf(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    f1: Option<Extension<VerifiedF1Read>>,
    Path((deal_uuid, invoice_id_raw)): Path<(String, String)>,
    query: Result<Query<PdfQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Some(Extension(f1)) = f1.filter(|Extension(f)| f.operation == "deals.invoices.pdf") else {
        return no_store_error(&denied());
    };
    let query = match query {
        Ok(Query(q)) => q,
        Err(_) => {
            return no_store_error(&deal::invalid(
                "unsupported query parameter; client URLs are forbidden",
            ));
        }
    };
    if !s.is_f1_pdf_enabled() {
        return no_store_error(&deal::pdf_unavailable("PDF preview is disabled"));
    }
    let Some(max_bytes) = s.f1_max_pdf_bytes() else {
        return no_store_error(&deal::pdf_unavailable(
            "installation PDF size limit is not configured",
        ));
    };
    let invoice_id = match DocumentId::parse(&invoice_id_raw) {
        Ok(id) => id,
        Err(_) => return no_store_error(&deal::hidden()),
    };
    let binding =
        match resolve_pdf_binding(&s, &c.tenant_ctx, &deal_uuid, &invoice_id, &f1, &query).await {
            Ok(b) => b,
            Err(prob) => return no_store_error(&prob),
        };
    let fetch_end = max_bytes; // Fetch at most max_bytes + 1 bytes (inclusive index 0..=max_bytes).
    let bytes = match s
        .custody
        .get_blob_stream(
            &c.tenant_ctx.org_id,
            &CustodyBlobRef(binding.blob_ref.clone()),
            Some(0),
            Some(fetch_end),
        )
        .await
    {
        Ok(data) => data,
        Err(err) if err.code == "aifina.resource.not_found" => {
            return no_store_error(&deal::hidden());
        }
        Err(_) => {
            return no_store_error(&deal::pdf_unavailable("PDF storage is unavailable"));
        }
    };
    if let Err(prob) = deal::validate_pdf_bytes(&bytes, &binding.sha256_hex, max_bytes) {
        return no_store_error(&prob);
    }
    // Post-read live re-verification prevents returning bytes if rights, grant, limit, or DB binding changed mid-flight.
    let post_now = current_epoch_secs(&s);
    if let Err(prob) = check_pdf_abilities(&s, &c.tenant_ctx, post_now) {
        return no_store_error(&prob);
    }
    if let Err(prob) = s.reverify_f1_read_live(&c.tenant_ctx, &f1, post_now) {
        return no_store_error(&prob);
    }
    if !s.is_f1_pdf_enabled() {
        return no_store_error(&deal::pdf_unavailable("PDF preview is disabled"));
    }
    let Some(post_max) = s.f1_max_pdf_bytes() else {
        return no_store_error(&deal::pdf_unavailable(
            "installation PDF size limit is not configured",
        ));
    };
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > post_max {
        return no_store_error(&deal::pdf_size_limit_exceeded());
    }
    let rechecked =
        match resolve_pdf_binding(&s, &c.tenant_ctx, &deal_uuid, &invoice_id, &f1, &query).await {
            Ok(b) => b,
            Err(prob) => return no_store_error(&prob),
        };
    if rechecked != binding {
        return no_store_error(&deal::snapshot_stale(
            "bound PDF artifact changed before response; reload the invoice row",
        ));
    }
    let len_str = bytes.len().to_string();
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/pdf")
        .header(header::CONTENT_LENGTH, len_str)
        .header(header::CACHE_CONTROL, NO_STORE_VALUE)
        .header(header::PRAGMA, "no-cache")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(
            header::CONTENT_DISPOSITION,
            "inline; filename=\"invoice.pdf\"",
        )
        .header("X-Artifact-Sha256", &binding.sha256_hex)
        .header("X-Aifina-Document-Revision", &binding.revision)
        .header("X-Aifina-Snapshot", &binding.snapshot);
    builder = builder.header("Vary", "X-Axioma-Sibling-Token, X-Sibling-Token");
    builder
        .body(Body::from(bytes))
        .unwrap_or_else(|_| no_store_error(&deal::pdf_unavailable("failed to build PDF response")))
}
