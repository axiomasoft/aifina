//! Authenticated report selection and pinned custody exports.
use super::personas::execute_query;
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, serve_pinned_artifact},
    wire::jcs_problem_response,
};
use aifina_core::ProblemDetails;
use aifina_ports::QueryRequest;
use axum::{
    extract::{Extension, State},
    http::HeaderMap,
    response::Response,
};
use serde::Deserialize;
use std::sync::Arc;
fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.analytics.invalid_report", e.to_string()).with_status(422)
}
fn request(body: &serde_json::Value) -> Result<QueryRequest, ProblemDetails> {
    let q: QueryRequest = QueryRequest::deserialize(body).map_err(invalid)?;
    if !aifina_store_pg::adapters::reports::registered(&q.view_key) {
        return Err(invalid("unknown report view"));
    }
    Ok(q)
}
#[utoipa::path(post,path="/api/v1/reports/query", operation_id="reports_query",tag="reports",request_body(content=Object,description="Report viewKey, limit, cursor and scoped filters"),responses((status=200,description="Canonical report rows and pinnedWatermark"),(status=403,description="Report or drilldown scope denied")))]
pub(crate) async fn query(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    match request(&c.parsed_body) {
        Ok(q) => execute_query(s, c, q).await,
        Err(e) => jcs_problem_response(&e),
    }
}
/// Stream `.xlsx` export artifact (`POST /api/v1/reports/export/xlsx`, `streaming_artifact`).
#[utoipa::path(
    post,
    path = "/api/v1/reports/export/xlsx",
    tag = "reports",
    request_body(content=Object,description="Report viewKey, filters, limit and optional sheetTitle. A sheetTitle alone creates an empty worksheet."),
    responses(
        (status = 200, description = "Full XLSX artifact stream"),
        (status = 206, description = "Partial content range replay from custody CAS")
    )
)]
pub(crate) async fn xlsx(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    h: HeaderMap,
) -> Response {
    export(s, c, h, false).await
}
#[utoipa::path(post,path="/api/v1/reports/export/pdf",tag="reports",request_body(content=Object,description="Report query and optional sheetTitle"),responses((status=200,description="Archival PDF"),(status=206,description="Custody byte range")))]
pub(crate) async fn pdf(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    h: HeaderMap,
) -> Response {
    export(s, c, h, true).await
}
async fn export(s: Arc<ApiState>, c: PipelineRequestContext, h: HeaderMap, pdf: bool) -> Response {
    let result = async {
        let title = c.parsed_body["sheetTitle"]
            .as_str()
            .unwrap_or("Report")
            .to_owned();
        let (watermark, rows) = if c.parsed_body.get("viewKey").is_some() || pdf {
            let q = request(&c.parsed_body)?;
            let mut page = s.semantic_query.execute(&c.tenant_ctx, q).await?;
            if page.next_cursor.is_some() {
                return Err(invalid("export exceeds requested page size"));
            }
            let pin = page.data["pinnedWatermark"]
                .as_str()
                .ok_or_else(|| invalid("missing report watermark"))?
                .to_owned();
            let rows = page
                .data
                .get_mut("rows")
                .and_then(serde_json::Value::as_array_mut)
                .map(std::mem::take)
                .ok_or_else(|| invalid("missing report rows"))?;
            (pin, rows)
        } else {
            // A sheet-title-only request creates an empty workbook, as permitted by the original DTO.
            ("0".to_owned(), Vec::new())
        };
        tokio::task::spawn_blocking(move || {
            aifina_render::skd_pivot_xlsx::render_report(&title, &watermark, &rows, pdf)
                .map(|bytes| (bytes, watermark))
        })
        .await
        .map_err(invalid)?
        .map_err(invalid)
    }
    .await;
    match result {
        Ok((bytes, pin)) => {
            serve_pinned_artifact(
                s,
                h,
                c,
                bytes,
                if pdf {
                    "application/pdf"
                } else {
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
                },
                pin,
            )
            .await
        }
        Err(e) => jcs_problem_response(&e),
    }
}

#[utoipa::path(post,path="/api/v1/reports/export/reconciliation", operation_id="reports_export_reconciliation",tag="reports",request_body(content=Object,description="reports.reconciliation query and legal title metadata"),responses((status=200,description="Validated sender XML, format 5.01")))]
pub(crate) async fn reconciliation(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    h: HeaderMap,
) -> Response {
    let result = async {
        let q = request(&c.parsed_body)?;
        if q.view_key != "reports.reconciliation" {
            return Err(invalid("settlement report required"));
        }
        let period = Deserialize::deserialize(&q.filters["period"]).map_err(invalid)?;
        let title = Deserialize::deserialize(&c.parsed_body["title"]).map_err(invalid)?;
        let page = s.semantic_query.execute(&c.tenant_ctx, q).await?;
        let pin = page.data["pinnedWatermark"]
            .as_str()
            .ok_or_else(|| invalid("missing watermark"))?
            .to_owned();
        let lines: Vec<_> = Vec::deserialize(&page.data["rows"]).map_err(invalid)?;
        let bytes = tokio::task::spawn_blocking(move || {
            aifina_store_sqlite::engines::reports::reconciliation_act_501::render(
                &title, period, &lines,
            )
        })
        .await
        .map_err(invalid)??;
        Ok((bytes, pin))
    }
    .await;
    match result {
        Ok((bytes, pin)) => serve_pinned_artifact(s, h, c, bytes, "application/xml", pin).await,
        Err(e) => jcs_problem_response(&e),
    }
}
