//! Authenticated EDO projection and durable post-commit operator delivery.
use super::bank_runtime::Gateway;
use crate::{
    adapters::payroll_egress::PayrollGateway,
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
    wire::jcs_problem_response,
};
use aifina_core::ProblemDetails;
use aifina_store_pg::edo_repo::PgEdoStore;
use aifina_store_sqlite::engines::{
    edo_commands as commands,
    edo_sync_worker::{EdoRuntime, MailboxConfig},
};
use axum::{
    Router,
    extract::{Extension, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) const LIST: &str = "/api/v1/edo/envelopes";
pub(super) const SYNC: &str = "/api/v1/edo/sync/trigger";
pub(super) const REPLY: &str = "/api/v1/edo/envelopes/{envId}/universal-message";
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(LIST, get(envelopes))
        .route(SYNC, post(sync))
        .route(REPLY, post(reply))
}
#[utoipa::path(get,path="/api/v1/edo/envelopes",tag="edo",responses((status=200,description="Newest organization envelopes and immutable artifact references")))]
pub(crate) async fn envelopes(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    super::personas::execute_query_view(s, c, commands::ENVELOPES, json!({})).await
}
#[utoipa::path(post,path="/api/v1/edo/sync/trigger", operation_id="edo_sync_trigger",tag="edo",request_body(content=Object,description="operatorCode and boxId"),params(("Idempotency-Key"=String,Header)),responses((status=202,description="Mailbox synchronization queued")))]
pub(crate) async fn sync(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    enqueue(s, c, commands::SYNC).await
}
#[utoipa::path(post,path="/api/v1/edo/envelopes/{envId}/universal-message",tag="edo",request_body(content=Object,description="Universal message code and optional reasonText"),params(("envId"=String,Path),("Idempotency-Key"=String,Header)),responses((status=202,description="Universal message queued")))]
pub(crate) async fn reply(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    enqueue(s, c, commands::REPLY).await
}

pub(crate) type Relay = (EdoRuntime, Arc<dyn commands::EdoWorkStore>);
async fn enqueue(s: Arc<ApiState>, c: PipelineRequestContext, command: &str) -> Response {
    let Some(relay) = s.edo.clone() else {
        return jcs_problem_response(
            &ProblemDetails::from_code("aifina.edo.unavailable", "EDO gateway unavailable")
                .with_status(503),
        );
    };
    let Some(claim) = &c.idempotency_claim else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "delivery key required",
        ));
    };
    let key = claim.idempotency_key.clone();
    let ctx = c.tenant_ctx.clone();
    let queued = |_: &serde_json::Value| json!({"status":"QUEUED"});
    let r = dispatch_idempotent_command(s.clone(), c, command, StatusCode::ACCEPTED, queued).await;
    if r.status().is_success() {
        tokio::spawn(async move {
            let (runtime, store) = relay.as_ref();
            let now = jiff::Timestamp::now();
            let work = runtime.deliver(&ctx, &key, store.as_ref(), s.custody.as_ref(), now);
            if let Err(e) = aifina_store_pg::with_pg_custody_context(ctx.clone(), false, work).await
            {
                tracing::warn!(org=%ctx.org_id,code=%e.code,"EDO delivery pending")
            }
        });
    }
    r
}
pub(crate) fn open(
    path: &Path,
    store: PgEdoStore,
    upload: Option<crate::production::AttachmentUpload>,
) -> Result<Arc<Relay>, ProblemDetails> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Config {
        mailboxes: Vec<MailboxConfig>,
        gateway_config: PathBuf,
        schema_dir: PathBuf,
    }
    let bad = || {
        ProblemDetails::from_code(
            "aifina.edo.config",
            "invalid operator configuration or missing parser worker",
        )
    };
    let mut config: Config =
        serde_json::from_slice(&std::fs::read(path).map_err(|_| bad())?).map_err(|_| bad())?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let worker = aifina_parser_sandbox::resolve_parser_worker_binary().ok_or_else(bad)?;
    let schema_dir = dir
        .join(config.schema_dir)
        .canonicalize()
        .map_err(|_| bad())?;
    let validator = aifina_parser_sandbox::SandboxedParserHost::new(worker, Some(schema_dir));
    let gateway = PayrollGateway::open(&dir.join(config.gateway_config))?;
    for mailbox in &mut config.mailboxes {
        mailbox.attachment_upload = upload;
    }
    let runtime = EdoRuntime {
        mailboxes: config.mailboxes,
        egress: Arc::new(Gateway(gateway)),
        validator: Arc::new(validator),
    };
    Ok(Arc::new((runtime, Arc::new(store))))
}
