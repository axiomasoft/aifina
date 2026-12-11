//! HTTP routes for holding VGO elimination (`conf:holding_vgo`) and consolidated reports.

use std::sync::Arc;

use aifina_core::{Money, ProblemDetails, WireMoney};
use aifina_ledger::domain::coa::BookScope;
use aifina_licensing::op_registry::{OperationLicenseClass, classify_http_operation};
use aifina_org::tenancy_hierarchy::OrgKind;
use aifina_ports::QueryRequest;
use aifina_store_sqlite::adapters::holding::{ERR_RSBU_WRITE_FORBIDDEN, ERR_UNRESOLVED_ICMR_DIFF};
use axum::{
    Router,
    extract::{Extension, State},
    http::StatusCode,
    response::Response,
    routing::post,
};
use serde::Deserialize;
use serde_json::json;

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
    total_eliminated: WireMoney,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConsolidatedReportRequest {
    posting_period: String,
    #[serde(default = "default_grouping")]
    grouping: String,
    mgmt_total: WireMoney,
    elim_total: WireMoney,
}

fn default_grouping() -> String {
    "ROLLUP".to_owned()
}
fn bad_req(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.holding.invalid_request", e.to_string()).with_status(422)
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
    if req.book_code != BookScope::MgmtElim.as_str()
        || req.org_kind != OrgKind::VirtualElimination.as_sql_str()
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                ERR_RSBU_WRITE_FORBIDDEN,
                format!("forbidden target `{}/{}`", req.org_kind, req.book_code),
            )
            .with_status(403),
        );
    }
    if req.icmr_statuses.iter().any(|s| s == "UNRESOLVED_DIFF") {
        return jcs_problem_response(
            &ProblemDetails::from_code(ERR_UNRESOLVED_ICMR_DIFF, "blocked by UNRESOLVED_DIFF")
                .with_status(409),
        );
    }
    let elim = match Money::try_from(req.total_eliminated) {
        Ok(m) => m,
        Err(e) => return jcs_problem_response(&bad_req(e)),
    };
    let (per, cls) = (req.posting_period, req.vgo_class);
    dispatch_idempotent_command(state, pctx, "ledger.holding.consolidate", StatusCode::OK, move |_| {
        json!({"slot": slot, "bookCode": "MGMT_ELIM", "postingPeriod": per, "vgoClass": cls, "totalEliminated": WireMoney::from(elim)})
    }).await
}

async fn consolidated(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response {
    let res = async {
        let req: ConsolidatedReportRequest = serde_json::from_value(pctx.parsed_body.clone()).map_err(bad_req)?;
        let (mgmt, elim) = (Money::try_from(req.mgmt_total).map_err(bad_req)?, Money::try_from(req.elim_total).map_err(bad_req)?);
        let consol = mgmt.checked_add(elim).map_err(bad_req)?;
        let page = state.semantic_query.execute(&pctx.tenant_ctx, QueryRequest {
            view_key: "holding.consolidated".into(),
            filters: json!({"postingPeriod": req.posting_period, "grouping": req.grouping}),
            cursor: None,
            limit: 100,
        }).await?;
        Ok::<_, ProblemDetails>(json!({"viewKey": "holding.consolidated", "postingPeriod": req.posting_period, "grouping": req.grouping, "mgmtTotal": WireMoney::from(mgmt), "elimTotal": WireMoney::from(elim), "consolidatedTotal": WireMoney::from(consol), "source": page.data}))
    }.await;
    match res {
        Ok(body) => jcs_json_response(StatusCode::OK, &body, &[]),
        Err(prob) => jcs_problem_response(&prob),
    }
}

#[cfg(test)]
mod tests {
    use super::{CONSOLIDATED_PATH, ELIMINATE_PATH};
    use crate::{ApiConfig, ApiState, BearerSession, build_router};
    use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
    use aifina_core::{ActorId, ActorKind, OrgId, SessionId, TenantId, jcs_sha256_hex};
    use aifina_ports::UiSchemaDocument;
    use aifina_studio::{adapters::yaml_loader, domain::catalog_guard::CatalogGuard};
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use serde_json::{Value, json};
    use std::{path::Path, sync::Arc};
    use tokio_util::sync::CancellationToken;
    use tower::ServiceExt;

    #[tokio::test]
    async fn holding_routes_slot_guard_and_studio_forms() -> Result<(), Box<dyn std::error::Error>>
    {
        let state = Arc::new(ApiState::new(
            ApiConfig::default(),
            CancellationToken::new(),
        ));
        let org_id = OrgId::from_parts(1, 0, 9);
        let actor_id = ActorId::from_parts(1, 0, 2);
        let persona = PersonaId::ChiefAccountant;
        state.authz.grant_role(
            UserRoleAssignment {
                id: "holding-fixture".into(),
                org_id: org_id.clone(),
                user_id: actor_id.to_string(),
                role_id: persona.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "holding consolidation route test".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
        state.register_bearer_session(
            "tok-holding",
            BearerSession {
                tenant_id: TenantId::from_parts(1, 0, 1),
                org_id,
                actor_id,
                actor_kind: ActorKind::Human,
                session_id: SessionId::from_parts(1, 0, 3),
                active_role_id: persona.as_str().into(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".into(),
                read_sensitive: true,
            },
        );
        let app = build_router(state);
        let call = |path: &'static str, key: Option<&'static str>, body: Value| {
            let app = app.clone();
            async move {
                let mut b = Request::builder()
                    .method("POST")
                    .uri(path)
                    .header("Authorization", "Bearer tok-holding")
                    .header("Content-Type", "application/json");
                if let Some(k) = key {
                    b = b.header("Idempotency-Key", k);
                }
                let resp = app.oneshot(b.body(Body::from(body.to_string()))?).await?;
                Ok::<_, Box<dyn std::error::Error>>((
                    resp.status().as_u16(),
                    serde_json::from_slice::<Value>(&to_bytes(resp.into_body(), 65536).await?)?,
                ))
            }
        };
        let ok_req = json!({"orgKind":"VIRTUAL_ELIMINATION","bookCode":"MGMT_ELIM","postingPeriod":"2026-03","vgoClass":"TURNOVER_AND_TAX","icmrStatuses":["MATCHED_EXACT"],"totalEliminated":{"minor":"10000000","currency":"RUB"}});
        assert_eq!(call(ELIMINATE_PATH, None, ok_req.clone()).await?.0, 400);
        let (st_r, p_r) = call(ELIMINATE_PATH, Some("holding-elim-rsbu-01"), json!({"orgKind":"LEGAL_ENTITY","bookCode":"RSBU","postingPeriod":"2026-03","vgoClass":"TURNOVER_AND_TAX","icmrStatuses":[],"totalEliminated":{"minor":"100","currency":"RUB"}})).await?;
        assert_eq!(
            (st_r, p_r["code"].as_str()),
            (403, Some("aifina.holding.rsbu_write_forbidden"))
        );
        let (st_d, p_d) = call(ELIMINATE_PATH, Some("holding-elim-diff-01"), json!({"orgKind":"VIRTUAL_ELIMINATION","bookCode":"MGMT_ELIM","postingPeriod":"2026-03","vgoClass":"TURNOVER_AND_TAX","icmrStatuses":["UNRESOLVED_DIFF"],"totalEliminated":{"minor":"100","currency":"RUB"}})).await?;
        assert_eq!(
            (st_d, p_d["code"].as_str()),
            (409, Some("aifina.holding.unresolved_icmr_diff"))
        );
        let (st_o, o_b) = call(ELIMINATE_PATH, Some("holding-elim-ok-0001"), ok_req).await?;
        assert_eq!(
            (st_o, o_b["data"]["slot"].as_str()),
            (200, Some("conf:holding_vgo"))
        );
        let (st_c, c_b) = call(CONSOLIDATED_PATH, Some("holding-consol-00001"), json!({"postingPeriod":"2026-03","grouping":"ROLLUP","mgmtTotal":{"minor":"6100000","currency":"RUB"},"elimTotal":{"minor":"-3100000","currency":"RUB"}})).await?;
        assert_eq!(
            (st_c, c_b["consolidatedTotal"]["minor"].as_str()),
            (200, Some("3000000"))
        );
        let yaml = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../../configs/holding/studio/holding_forms.aifina.yaml"),
        )?;
        assert!(yaml.lines().count() <= 160);
        let doc: Value = serde_json::from_slice(&yaml_loader::load(&yaml)?.jcs)?;
        CatalogGuard::from_schema()
            .map_err(|e| format!("{e:?}"))?
            .validate_renderer_document(&UiSchemaDocument {
                form_key: "holding.consolidation_workbench".into(),
                version: 1,
                schema_sha256: jcs_sha256_hex(&doc)?,
                schema_json: doc,
            })?;
        Ok(())
    }
}
