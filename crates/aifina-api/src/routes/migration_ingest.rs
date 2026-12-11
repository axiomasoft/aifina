//! Hand off completed organization-scoped CAS uploads to immutable migration custody.
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
    wire::jcs_problem_response,
};
use aifina_core::ProblemDetails;
use aifina_migration::ingest::{
    DonorTopology,
    staging::{self, Intake, Source},
};
use aifina_ports::CustodyBlobRef;
use axum::{
    extract::{Extension, State},
    http::StatusCode,
    response::Response,
};
use serde::Deserialize;
use std::sync::Arc;

pub(crate) const PATH: &str = "/api/v1/migration/ingest";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Upload {
    blob_id: String,
    workbook_id: Option<String>,
    source: Source,
    topology: DonorTopology,
}

async fn retain(
    state: &ApiState,
    c: &PipelineRequestContext,
    id: &str,
) -> Result<CustodyBlobRef, ProblemDetails> {
    let org = &c.tenant_ctx.org_id;
    let length = state.cas_store.blob_len(org.as_str(), id)?;
    if !(1..=aifina_parser_sandbox::MAX_IPC_FRAME_BYTES as u64).contains(&length) {
        return Err(ProblemDetails::from_code(
            "aifina.parser.payload_too_large",
            "invalid migration source length",
        )
        .with_status(413));
    }
    let bytes = state
        .cas_store
        .read_blob_slice(org.as_str(), id, 0, length - 1)?;
    let receipt = aifina_store_pg::with_pg_custody_context(
        c.tenant_ctx.clone(),
        c.held_shared_pod_permit,
        state
            .custody
            .put_immutable_blob(org, &bytes, "application/octet-stream", id),
    )
    .await?;
    Ok(receipt.blob_ref)
}

#[utoipa::path(post,path="/api/v1/migration/ingest",tag="migration",request_body(content=Object,description="Completed CAS blobId, optional workbookId, source (afmig, enterprise_data, zero_epf), and donor topology"),params(("Idempotency-Key"=String,Header)),responses((status=201,description="Committed staging batch, row counts and immutable source reference")))]
pub(crate) async fn ingest(
    State(s): State<Arc<ApiState>>,
    Extension(mut c): Extension<PipelineRequestContext>,
) -> Response {
    let result = async {
        staging::authorize(&c.tenant_ctx, false)?;
        let invalid = |e: serde_json::Error| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                .with_status(422)
        };
        let upload: Upload = serde_json::from_value(c.parsed_body.take()).map_err(invalid)?;
        let blob_ref = retain(&s, &c, &upload.blob_id).await?;
        let workbook_ref = match upload.workbook_id {
            Some(id) => Some(retain(&s, &c, &id).await?),
            None => None,
        };
        serde_json::to_value(Intake {
            blob_ref,
            workbook_ref,
            source: upload.source,
            topology: upload.topology,
        })
        .map_err(invalid)
    }
    .await;
    match result {
        Ok(value) => c.parsed_body = value,
        Err(p) => {
            super::pii_vault::release_claim_best_effort(&s, &c).await;
            return jcs_problem_response(&p);
        }
    }
    dispatch_idempotent_command(s, c, staging::INGEST, StatusCode::CREATED, |_| {
        serde_json::json!({})
    })
    .await
}
