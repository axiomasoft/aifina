//! Statutory tax routes on the authenticated CommandBus and SemanticQuery.
use super::personas::execute_query_view;
use crate::{
    middleware::{PipelineRequestContext, current_epoch_secs},
    router::{ApiState, dispatch_idempotent_command},
    wire::jcs_problem_response,
};
use aifina_core::{ProblemDetails, TaxId};
use aifina_store_pg::adapters::ru_tks::{
    approval::{Approval, forbidden},
    submission_orchestrator::{PACKAGE, SUBMIT},
};
use axum::{
    Router,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/tax/vat/books", get(books))
        .route("/api/v1/tax/usn/kudir", get(kudir))
        .route("/api/v1/tax/returns/generate", post(generate))
        .route("/api/v1/tax/returns/{returnId}/submit", post(submit))
        .route("/api/v1/tax/demands", get(demands))
        .route(
            "/api/v1/tax/demands/{demandId}/build-package",
            post(build_package),
        )
}
fn bind(ctx: &mut PipelineRequestContext, key: &str, id: TaxId) -> Result<(), ProblemDetails> {
    let invalid = || {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "body must match the target in the URL",
        )
        .with_status(400)
    };
    let obj = ctx.parsed_body.as_object_mut().ok_or_else(invalid)?;
    if obj
        .get(key)
        .is_some_and(|v| v.as_str() != Some(id.as_str()))
    {
        return Err(invalid());
    }
    obj.insert(key.into(), json!(id));
    Ok(())
}
#[utoipa::path(post,path="/api/v1/tax/returns/generate",tag="tax",request_body=Object,responses((status=201,description="Compiled, sealed declaration")))]
pub(crate) async fn generate(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        "tax.compile_return",
        StatusCode::CREATED,
        Clone::clone,
    )
    .await
}
#[utoipa::path(post,path="/api/v1/tax/returns/{returnId}/submit",tag="tax",params(("returnId"=String,Path)),request_body=Object,responses((status=201,description="Signed submission queued"),(status=403,description="Interactive approval required")))]
pub(crate) async fn submit(
    State(s): State<Arc<ApiState>>,
    Extension(mut c): Extension<PipelineRequestContext>,
    Path(id): Path<TaxId>,
) -> Response {
    if let Err(e) = bind(&mut c, "returnId", id) {
        return jcs_problem_response(&e);
    }
    let result = (|| {
        let proof = c.human_actor_proof.clone().ok_or_else(forbidden)?;
        let (ev, delegated) = s.authz.with_lock(|st| {
            Ok((
                st.trusted_mfa
                    .get(&proof.proof_token)
                    .cloned()
                    .ok_or_else(forbidden)?,
                st.ai_delegated_sessions
                    .contains(c.tenant_ctx.session_id.as_str()),
            ))
        })?;
        Approval::verify(
            &c.tenant_ctx,
            &c.parsed_body,
            proof,
            &ev,
            delegated,
            current_epoch_secs(&s),
        )
    })();
    let approval = match result {
        Ok(a) => a,
        Err(e) => return jcs_problem_response(&e),
    };
    let ctx = c.tenant_ctx.clone();
    let response = approval
        .run(dispatch_idempotent_command(
            s.clone(),
            c,
            SUBMIT,
            StatusCode::CREATED,
            |_| json!({}),
        ))
        .await;
    if response.status().is_success() {
        super::tks_worker::wake(s, ctx);
    }
    response
}
#[utoipa::path(post,path="/api/v1/tax/demands/{demandId}/build-package",tag="tax",params(("demandId"=String,Path)),request_body=Object,responses((status=201,description="Article 88.3 explanation or Article 93 archived document package")))]
pub(crate) async fn build_package(
    State(s): State<Arc<ApiState>>,
    Extension(mut c): Extension<PipelineRequestContext>,
    Path(id): Path<TaxId>,
) -> Response {
    if let Err(e) = bind(&mut c, "demandId", id) {
        return jcs_problem_response(&e);
    }
    let key = if c.parsed_body.get("fileId").is_some() {
        aifina_pack_ru_connector::archive::PACKAGE
    } else {
        PACKAGE
    };
    dispatch_idempotent_command(s, c, key, StatusCode::CREATED, |_| json!({})).await
}
#[utoipa::path(get,path="/api/v1/tax/demands",tag="tax",responses((status=200,description="Incoming demands and separate statutory deadlines")))]
pub(crate) async fn demands(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    execute_query_view(s, c, "ru.tks.demands", json!({})).await
}
#[derive(Deserialize)]
pub(crate) struct BookFilters {
    kind: Option<String>,
    #[serde(flatten)]
    filters: std::collections::BTreeMap<String, String>,
}
#[utoipa::path(get,path="/api/v1/tax/vat/books",tag="tax",params(("kind"=Option<String>,Query,description="sales or purchase")),responses((status=200,description="VAT book rows")))]
pub(crate) async fn books(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Query(q): Query<BookFilters>,
) -> Response {
    let view = match q.kind.as_deref() {
        None | Some("sales") => "ru.vat.sales_book",
        Some("purchase") => "ru.vat.purchase_book",
        _ => {
            return jcs_problem_response(
                &ProblemDetails::from_code("aifina.validation.invalid_payload", "unknown VAT book")
                    .with_status(400),
            );
        }
    };
    execute_query_view(s, c, view, json!(q.filters)).await
}
#[utoipa::path(get,path="/api/v1/tax/usn/kudir",tag="tax",params(("filingUnitId"=String,Query),("period"=String,Query)),responses((status=200,description="Income and expense ledger")))]
pub(crate) async fn kudir(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Query(q): Query<std::collections::BTreeMap<String, String>>,
) -> Response {
    execute_query_view(s, c, "tax.usn.kudir", json!(q)).await
}
