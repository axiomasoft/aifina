//! Authenticated EDO projection and durable post-commit operator delivery.
use super::bank_runtime::Gateway;
use crate::{
    adapters::payroll_egress::PayrollGateway,
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
    wire::{jcs_json_response, jcs_problem_response},
};
use aifina_authz::human_actor_proof::{HumanActorProofVerifier, OperationProofBinding};
use aifina_core::{ActorKind, BusinessDate, ProblemDetails};
use aifina_store_pg::edo_repo::PgEdoStore;
use aifina_store_sqlite::engines::{
    edo_commands as commands,
    edo_sync_worker::{EdoRuntime, MailboxConfig},
};
use axum::{
    Router,
    extract::{Extension, Path as AxumPath, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
};

pub(super) const LIST: &str = "/api/v1/edo/envelopes";
pub(super) const DELIVERIES: &str = "/api/v1/edo/deliveries";
pub(super) const DELIVERY: &str = "/api/v1/edo/deliveries/{deliveryKey}";
pub(super) const HISTORY: &str = "/api/v1/edo/history";
pub(super) const SYNC: &str = "/api/v1/edo/sync/trigger";
pub(super) const REPLY: &str = "/api/v1/edo/envelopes/{envId}/universal-message";
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(LIST, get(envelopes))
        .route(DELIVERIES, get(deliveries))
        .route(DELIVERY, get(delivery))
        .route(HISTORY, get(history))
        .route(SYNC, post(sync))
        .route(REPLY, post(reply))
}
pub(crate) fn last_exchange_at(s: &ApiState, org_id: &str) -> Option<String> {
    s.edo_last_exchange
        .lock()
        .ok()
        .and_then(|map| map.get(org_id).cloned())
}
fn record_last_exchange(s: &ApiState, org_id: &str, ts: jiff::Timestamp) {
    if let Ok(mut map) = s.edo_last_exchange.lock() {
        map.insert(org_id.to_owned(), ts.to_string());
    }
}
fn unavailable_response(s: &ApiState, org_id: &str) -> Response {
    let last = last_exchange_at(s, org_id).unwrap_or_else(|| "never".to_owned());
    jcs_problem_response(
        &ProblemDetails::from_code("aifina.edo.unavailable", "EDO gateway unavailable")
            .with_status(503)
            .with_hint(format!(
                "reason=gateway_unavailable;lastExchangeAt={last};queued=false"
            )),
    )
}
#[utoipa::path(get,path="/api/v1/edo/envelopes",tag="edo",responses((status=200,description="Newest organization envelopes and immutable artifact references")))]
pub(crate) async fn envelopes(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    super::personas::execute_query_view(s, c, commands::ENVELOPES, json!({})).await
}
#[utoipa::path(get,path="/api/v1/edo/deliveries",tag="edo",responses((status=200,description="Queued and completed EDO delivery jobs without implying delivery confirmation")))]
pub(crate) async fn deliveries(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    super::personas::execute_query_view(s, c, commands::DELIVERIES, json!({})).await
}
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HistoryQuery {
    #[serde(default)]
    document_id: Option<String>,
}
#[utoipa::path(get,path="/api/v1/edo/history",tag="edo",params(("documentId"=Option<String>,Query,description="Optional primary document ID filter")),responses((status=200,description="Reconstructed monotonic operator event history, titles, and receipts"),(status=403,description="History requires organization-wide visibility")))]
pub(crate) async fn history(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    axum::extract::Query(query): axum::extract::Query<HistoryQuery>,
) -> Response {
    let filters = match query.document_id {
        Some(doc_id) => json!({"documentId": doc_id}),
        None => json!({}),
    };
    super::personas::execute_query_view(
        s,
        c,
        aifina_store_sqlite::engines::edo_history::HISTORY,
        filters,
    )
    .await
}
#[utoipa::path(get,path="/api/v1/edo/deliveries/{deliveryKey}",tag="edo",params(("deliveryKey"=String,Path)),responses((status=200,description="Read single delivery job by deliveryKey without resending content"),(status=404,description="Delivery job not found")))]
pub(crate) async fn delivery(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    AxumPath(delivery_key): AxumPath<String>,
) -> Response {
    let org_id = c.tenant_ctx.org_id.to_string();
    let last_exchange = last_exchange_at(&s, &org_id);
    let q = aifina_ports::QueryRequest {
        view_key: commands::DELIVERIES.into(),
        filters: json!({"deliveryKey": delivery_key}),
        cursor: None,
        limit: 1,
    };
    let page = match s.semantic_query.execute(&c.tenant_ctx, q).await {
        Ok(page) => page,
        Err(prob) => return jcs_problem_response(&prob),
    };
    let Some(mut item) = page.data.as_array().and_then(|rows| rows.first()).cloned() else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.edo.delivery_not_found",
                "delivery job not found for deliveryKey in current organization",
            )
            .with_status(404)
            .with_hint(format!(
                "lastExchangeAt={}",
                last_exchange.as_deref().unwrap_or("never")
            )),
        );
    };
    if let Some(obj) = item.as_object_mut() {
        obj.insert("lastExchangeAt".into(), json!(last_exchange));
    }
    jcs_json_response(StatusCode::OK, &json!({"data": item}), &[])
}
#[utoipa::path(post,path="/api/v1/edo/sync/trigger", operation_id="edo_sync_trigger",tag="edo",request_body(content=Object,description="operatorCode and boxId"),params(("Idempotency-Key"=String,Header)),responses((status=202,description="Mailbox synchronization queued"),(status=503,description="EDO gateway unavailable")))]
pub(crate) async fn sync(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    for forbidden in ["code", "reasonText", "legacyReceipt", "envelopeId"] {
        if c.parsed_body.get(forbidden).is_some() {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.edo.invalid",
                    format!("sync command must not contain reply field '{forbidden}'"),
                )
                .with_status(422),
            );
        }
    }
    enqueue(s, c, commands::SYNC).await
}
fn verify_signed_reply_actor(
    s: &ApiState,
    c: &PipelineRequestContext,
) -> Result<(), ProblemDetails> {
    if c.tenant_ctx.actor_kind != ActorKind::Human {
        return Err(ProblemDetails::from_code(
            "aifina.auth.ai_execution_forbidden",
            "signed EDO content requires an interactive human actor proof",
        )
        .with_status(403));
    }
    let factors = c.human_actor_proof.as_ref().and_then(|p| {
        s.authz
            .with_lock(|st| Ok(st.trusted_mfa.get(&p.proof_token).cloned()))
            .ok()
            .flatten()
            .map(|ev| (p, ev))
    });
    let (proof, evidence) = factors.ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.auth.ai_execution_forbidden",
            "signed EDO content requires verified human MFA proof",
        )
        .with_status(403)
    })?;
    let bound_op = evidence.bound_operation.as_deref();
    let ability = match bound_op {
        Some("edo.envelope.stage_reply") => "edo.envelope.stage_reply",
        Some("edo.document.sign_ukep") => "edo.document.sign_ukep",
        _ => {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "human actor proof is not bound to EDO reply or signing",
            )
            .with_status(403));
        }
    };
    let now = crate::middleware::current_epoch_secs(s);
    HumanActorProofVerifier::verify(
        Some(proof),
        Some(&evidence),
        &c.tenant_ctx.actor_id,
        &c.tenant_ctx.session_id,
        Some(&OperationProofBinding {
            ability_key: ability.into(),
            payment_scope: None,
            amount_minor: None,
            account: None,
        }),
        now,
    )
}
async fn validate_reply_preflight(
    s: &ApiState,
    c: &PipelineRequestContext,
    relay: &Relay,
) -> Result<(), ProblemDetails> {
    let has_legacy_receipt = c
        .parsed_body
        .get("legacyReceipt")
        .is_some_and(|v| !v.is_null());
    if has_legacy_receipt {
        verify_signed_reply_actor(s, c)?;
    }
    let code = c
        .parsed_body
        .get("code")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ProblemDetails::from_code("aifina.edo.invalid", "missing universal message code")
                .with_status(422)
        })?;
    let requires_dual_receipt = matches!(code, "US1999" | "US2999");
    if requires_dual_receipt {
        let env_id = c
            .parsed_body
            .get("envelopeId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let page = s
            .semantic_query
            .execute(
                &c.tenant_ctx,
                aifina_ports::QueryRequest {
                    view_key: commands::ENVELOPES.into(),
                    filters: json!({}),
                    cursor: None,
                    limit: 100,
                },
            )
            .await?;
        let env_row = page
            .data
            .as_array()
            .and_then(|rows| rows.iter().find(|r| r["id"] == env_id))
            .ok_or_else(|| {
                ProblemDetails::from_code("aifina.edo.not_found", "envelope absent")
                    .with_status(404)
            })?;
        let op = env_row["operator_code"].as_str().unwrap_or_default();
        let box_id = env_row["box_id"].as_str().unwrap_or_default();
        let cfg = relay
            .0
            .mailboxes
            .iter()
            .find(|m| m.org_id == c.tenant_ctx.org_id && m.mailbox.matches(op, box_id))
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.edo.invalid",
                    "envelope mailbox is not configured for current organization",
                )
                .with_status(422)
            })?;
        let today =
            BusinessDate::from_utc_ms(jiff::Timestamp::now().as_millisecond()).map_err(|e| {
                ProblemDetails::from_code("aifina.edo.invalid", e.to_string()).with_status(422)
            })?;
        let default_cutoff = jiff::civil::Date::constant(2027, 1, 11);
        let cutoff = cfg
            .universal_messages_start_date
            .map_or(default_cutoff, |d| d.inner().min(default_cutoff));
        if today.inner() < cutoff {
            let valid_pair = c
                .parsed_body
                .get("legacyReceipt")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.len() == 2
                        && arr[0].as_str().is_some_and(|s| !s.trim().is_empty())
                        && arr[1].as_str().is_some_and(|s| !s.trim().is_empty())
                        && arr[0] != arr[1]
                });
            if !valid_pair {
                return Err(ProblemDetails::from_code(
                    "aifina.edo.invalid",
                    "dual receipt policy requires signed legacyReceipt pair before cutoff",
                )
                .with_status(422));
            }
            if !has_legacy_receipt {
                verify_signed_reply_actor(s, c)?;
            }
        }
    }
    Ok(())
}
#[utoipa::path(post,path="/api/v1/edo/envelopes/{envId}/universal-message",tag="edo",request_body(content=Object,description="Universal message code, optional reasonText, and signed legacyReceipt pair when required"),params(("envId"=String,Path),("Idempotency-Key"=String,Header),("X-Human-Actor-Proof"=Option<String>,Header)),responses((status=202,description="Universal message queued (delivery unconfirmed until operator receipt)"),(status=403,description="Human proof or permission required"),(status=409,description="Duplicate delivery job for recipient and version"),(status=503,description="EDO gateway unavailable or sending disabled")))]
pub(crate) async fn reply(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    if s.edo_send_disabled.load(Ordering::Acquire) {
        let last = last_exchange_at(&s, c.tenant_ctx.org_id.as_str())
            .unwrap_or_else(|| "never".to_owned());
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.edo.send_disabled",
                "Creating new EDO replies is disabled; queue and history reads remain available",
            )
            .with_status(503)
            .with_hint(format!("reason=send_disabled;lastExchangeAt={last}")),
        );
    }
    let Some(relay) = s.edo.clone() else {
        return unavailable_response(&s, c.tenant_ctx.org_id.as_str());
    };
    if let Err(prob) = validate_reply_preflight(&s, &c, relay.as_ref()).await {
        return jcs_problem_response(&prob);
    }
    enqueue(s, c, commands::REPLY).await
}

pub(crate) type Relay = (EdoRuntime, Arc<dyn commands::EdoWorkStore>);
async fn enqueue(s: Arc<ApiState>, c: PipelineRequestContext, command: &str) -> Response {
    let Some(relay) = s.edo.clone() else {
        return unavailable_response(&s, c.tenant_ctx.org_id.as_str());
    };
    let Some(claim) = &c.idempotency_claim else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "delivery key required",
        ));
    };
    let key = claim.idempotency_key.clone();
    let ctx = c.tenant_ctx.clone();
    let queued = |_: &serde_json::Value| json!({"status":"QUEUED","deliveryConfirmed":false});
    let r = dispatch_idempotent_command(s.clone(), c, command, StatusCode::ACCEPTED, queued).await;
    if r.status().is_success() {
        let state = s.clone();
        tokio::spawn(async move {
            let (runtime, store) = relay.as_ref();
            let now = jiff::Timestamp::now();
            let work = runtime.deliver(&ctx, &key, store.as_ref(), state.custody.as_ref(), now);
            match aifina_store_pg::with_pg_custody_context(ctx.clone(), false, work).await {
                Ok(()) => record_last_exchange(&state, ctx.org_id.as_str(), now),
                Err(e) => {
                    tracing::warn!(org=%ctx.org_id,code=%e.code,"EDO delivery pending")
                }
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
