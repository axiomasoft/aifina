//! HTTP routes for holding VGO elimination (`conf:holding_vgo`) and consolidated reports.

#[path = "holding_consolidated.rs"]
mod consolidated;
#[cfg(test)]
#[path = "holding_tests.rs"]
mod tests;

use std::sync::Arc;

use aifina_core::{ProblemDetails, WireMoney};
use aifina_ledger::adapters::holding::{ERR_RSBU_WRITE_FORBIDDEN, ERR_UNRESOLVED_ICMR_DIFF};
use aifina_ledger::domain::coa::BookScope;
use aifina_licensing::op_registry::{OperationLicenseClass, classify_http_operation};
use aifina_org::tenancy_hierarchy::OrgKind;
use axum::{
    Router,
    extract::{Extension, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::post,
};
use serde::Deserialize;
use serde_json::json;

use self::consolidated::{ConsolidatedReportRequest, bad_req, execute_consolidated};
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
    wire::{jcs_json_response, jcs_problem_response},
};

pub(crate) const ELIMINATE_PATH: &str = "/api/v1/ledger/holding/eliminate";
pub(crate) const CONSOLIDATED_PATH: &str = "/api/v1/reports/holding/consolidated";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EliminateRequest {
    org_kind: String,
    book_code: String,
    posting_period: String,
    vgo_class: String,
    #[serde(default)]
    icmr_statuses: Vec<String>,
    /// Accepted so older clients still deserialize. Never copied into the receipt.
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "kept so an old eliminate body still parses; the amount is not returned"
    )]
    total_eliminated: Option<WireMoney>,
}

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(ELIMINATE_PATH, post(eliminate))
        .route(CONSOLIDATED_PATH, post(consolidated))
}

async fn eliminate(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response {
    let slot = match classify_http_operation("POST", ELIMINATE_PATH) {
        OperationLicenseClass::StatutoryCompletion { slot_hint: Some(s) } => s,
        _ => "conf:holding_vgo",
    };
    let req: EliminateRequest = match serde_json::from_value(pctx.parsed_body.clone()) {
        Ok(r) => r,
        Err(e) => return jcs_problem_response(&bad_req(e)),
    };
    let EliminateRequest {
        org_kind,
        book_code,
        posting_period,
        vgo_class,
        icmr_statuses,
        total_eliminated: _,
    } = req;
    if book_code != BookScope::MgmtElim.as_str()
        || org_kind != OrgKind::VirtualElimination.as_sql_str()
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                ERR_RSBU_WRITE_FORBIDDEN,
                format!("forbidden target `{org_kind}/{book_code}`"),
            )
            .with_status(403),
        );
    }
    if icmr_statuses.iter().any(|s| s == "UNRESOLVED_DIFF") {
        return jcs_problem_response(
            &ProblemDetails::from_code(ERR_UNRESOLVED_ICMR_DIFF, "blocked by UNRESOLVED_DIFF")
                .with_status(409),
        );
    }
    dispatch_idempotent_command(state, pctx, "ledger.holding.consolidate", StatusCode::OK, move |_| {
        json!({"slot": slot, "bookCode": "MGMT_ELIM", "postingPeriod": posting_period, "vgoClass": vgo_class})
    }).await
}

async fn consolidated(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    headers: HeaderMap,
) -> Response {
    let header_client_ver = headers
        .get(crate::routes::action_results::CLIENT_VERSION_HEADER)
        .and_then(|v| v.to_str().ok());
    let res = async {
        let req: ConsolidatedReportRequest =
            serde_json::from_value(pctx.parsed_body.clone()).map_err(bad_req)?;
        execute_consolidated(state.semantic_query.as_ref(), &pctx, req, header_client_ver).await
    }
    .await;
    match res {
        Ok(body) => jcs_json_response(StatusCode::OK, &body, &[]),
        Err(prob) => jcs_problem_response(&prob),
    }
}
