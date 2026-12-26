//! Treasury REST commands and projections use the same registry as the native bridge.
use super::personas::execute_query_view;
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
};
use aifina_core::{PaymentId, ProblemDetails, TenantCtx};
use aifina_treasury::adapters::sql::treasury_requests as treasury;
use axum::{
    Router,
    extract::{Extension, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::sync::Arc;

const REQUESTS: &str = "/api/v1/treasury/requests";
pub(crate) const APPROVAL: &str = "/api/v1/treasury/requests/{reqId}/approve";
pub(crate) const REJECT_ESCALATION: &str = "/api/v1/treasury/requests/{reqId}/reject-escalation";
pub(crate) const RE_REVIEW: &str = "/api/v1/treasury/requests/{reqId}/re-review";
pub(crate) const REPLACE: &str = "/api/v1/treasury/requests/{reqId}/replace";
const CALENDAR: &str = "/api/v1/treasury/calendar";
const LIMITS: &str = "/api/v1/treasury/bdds-limits";

pub(crate) fn ability(method: &str, path: &str) -> Option<&'static str> {
    match (method, path) {
        ("GET", CALENDAR | LIMITS | "/api/v1/treasury/forecast") => Some(treasury::READ),
        ("PUT", LIMITS) => Some(treasury::MANAGE),
        ("POST", REQUESTS | "/api/v1/treasury/forecast") => Some(treasury::CREATE),
        ("POST", APPROVAL | REJECT_ESCALATION | RE_REVIEW | REPLACE) => Some(treasury::APPROVE),
        _ => None,
    }
}
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(REQUESTS, post(create))
        .route(APPROVAL, post(approve))
        .route(REJECT_ESCALATION, post(reject_escalation))
        .route(RE_REVIEW, post(re_review))
        .route(REPLACE, post(replace_request))
        .route(CALENDAR, get(calendar))
        .route(LIMITS, get(limits).put(manage))
}

fn bind_path_req_id(path: &str, body: &mut Value, field_name: &str) -> Result<(), ProblemDetails> {
    let invalid = || {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "Invalid treasury request path binding",
        )
        .with_status(422)
    };
    let id: PaymentId = path
        .split('/')
        .rev()
        .nth(1)
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    if body.is_null() {
        *body = json!({});
    }
    let fields = body.as_object_mut().ok_or_else(invalid)?;
    if let Some(existing) = fields.get(field_name) {
        if existing.as_str() != Some(id.as_str()) {
            return Err(invalid());
        }
    } else {
        fields.insert(field_name.to_owned(), json!(id));
    }
    Ok(())
}
/// Bind the path and trusted payment facts before the receipt fingerprint and MFA checks.
pub(crate) async fn bind(
    state: &ApiState,
    ctx: &TenantCtx,
    path: &str,
    body: &mut Value,
) -> Result<(), ProblemDetails> {
    let invalid = || {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "Invalid treasury approval binding",
        )
        .with_status(422)
    };
    let id: PaymentId = path
        .split('/')
        .rev()
        .nth(1)
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    let mut page = state
        .semantic_query
        .execute(
            ctx,
            aifina_ports::QueryRequest {
                view_key: treasury::BINDING.into(),
                filters: json!({"id":id}),
                cursor: None,
                limit: 1,
            },
        )
        .await?;
    if body.is_null() {
        *body = json!({});
    }
    let fields = body.as_object_mut().ok_or_else(invalid)?;
    let mut take = |key: &str| page.data.get_mut(key).map(Value::take).unwrap_or_default();
    super::bank_payment_orders::bind_fields(
        fields,
        [
            ("id", json!(id)),
            ("resourceId", json!(id)),
            ("amount", take("amount")),
            ("bankAccount", take("bankAccount")),
        ],
        invalid,
    )
}
pub(crate) async fn command(
    s: Arc<ApiState>,
    c: PipelineRequestContext,
    key: &str,
    status: StatusCode,
) -> Response {
    let settle_target = if key == treasury::SETTLE {
        let oid = c
            .parsed_body
            .get("id")
            .and_then(Value::as_str)
            .and_then(|v| PaymentId::parse(v).ok());
        let stmt = c
            .parsed_body
            .get("statementId")
            .and_then(Value::as_str)
            .and_then(|v| aifina_core::PrefixedUlid::parse(v).ok());
        oid.zip(stmt)
    } else {
        None
    };
    let tenant_ctx = c.tenant_ctx.clone();
    let dir = s.bank.as_ref().map(|b| b.preflight_dir.clone());
    let dispatch = dispatch_idempotent_command(Arc::clone(&s), c, key, status, |_| json!({}));
    let resp = if let Some(dir) = dir {
        treasury::PREFLIGHT_DIR.scope(dir, dispatch).await
    } else {
        dispatch.await
    };
    if let Some((order_id, statement_id)) = settle_target
        && resp.status().is_success()
    {
        let (parts, body) = resp.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1024 * 1024).await else {
            return crate::wire::jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "failed to read settlement receipt body",
                )
                .with_status(503),
            );
        };
        if let Ok(env) = serde_json::from_slice::<Value>(&bytes)
            && let Some(paid_val) = env.get("data").and_then(|d| d.get("paid")).cloned()
            && let Ok(paid) = serde_json::from_value::<aifina_core::Money>(paid_val)
            && let Err(prob) = super::bank_payment_orders::sync_b31_settlement(
                &s,
                &tenant_ctx,
                &order_id,
                &statement_id,
                paid,
            )
            .await
        {
            return crate::wire::jcs_problem_response(
                &prob.with_correlation_id(tenant_ctx.correlation_id.to_string()),
            );
        }
        return Response::from_parts(parts, axum::body::Body::from(bytes));
    }
    resp
}
#[utoipa::path(post,path="/api/v1/treasury/requests", operation_id="treasury_request_create",tag="treasury",params(("Idempotency-Key"=String,Header)),request_body(content=Object,description="id, limitId, payerAccountId, payeeId, payeeAccount, plannedDay, statutoryPriority21, priorityBucket, amount and optional unsigned payment form"),responses((status=201,description="Payment request saved")))]
pub(crate) async fn create(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    command(s, c, treasury::CREATE, StatusCode::CREATED).await
}
#[utoipa::path(post,path="/api/v1/treasury/requests/{reqId}/approve",tag="treasury",params(("reqId"=String,Path),("Idempotency-Key"=String,Header),("X-Human-Actor-Proof"=String,Header)),request_body(content=Object,description="Optional approvalId and unsigned form if not previously supplied"),responses((status=200,description="Decision and budget status"),(status=403,description="SoD conflict"),(status=428,description="Dual control required")))]
pub(crate) async fn approve(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    command(s, c, treasury::APPROVE, StatusCode::OK).await
}
#[utoipa::path(post,path="/api/v1/treasury/requests/{reqId}/reject-escalation",tag="treasury",params(("reqId"=String,Path),("Idempotency-Key"=String,Header)),request_body(content=Object,description="attemptKey and mandatory reason"),responses((status=200,description="Escalation rejected without reserve change"),(status=409,description="State conflict or replay mismatch")))]
pub(crate) async fn reject_escalation(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    command(s, c, treasury::ESCALATION_REJECT, StatusCode::OK).await
}
#[utoipa::path(post,path="/api/v1/treasury/requests/{reqId}/re-review",tag="treasury",params(("reqId"=String,Path),("Idempotency-Key"=String,Header),("X-Human-Actor-Proof"=String,Header)),request_body(content=Object,description="attemptKey, budgetRevisionNo, amount, payeeAccount and optional unsigned form"),responses((status=200,description="Re-review outcome"),(status=409,description="Stale revision or replay mismatch")))]
pub(crate) async fn re_review(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    command(s, c, treasury::ESCALATION_REREVIEW, StatusCode::OK).await
}
#[utoipa::path(post,path="/api/v1/treasury/requests/{reqId}/replace",tag="treasury",params(("reqId"=String,Path),("Idempotency-Key"=String,Header)),request_body(content=Object,description="attemptKey, newRequestId, expectedRevision, newAmount, newPayeeId, newPayeeAccount, payeeVerified and reason"),responses((status=200,description="Prior request cancelled with single reserve release and linked replacement created"),(status=409,description="State conflict or replay mismatch"),(status=503,description="Replacement disabled")))]
pub(crate) async fn replace_request(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    command(s, c, treasury::REPLACE, StatusCode::OK).await
}
#[utoipa::path(put,path="/api/v1/treasury/bdds-limits",tag="treasury",params(("Idempotency-Key"=String,Header)),request_body(content=Object,description="id, directionId, articleId, periodMonth, limit money and policy (SIGNAL or BLOCKING_ESCALATE)"),responses((status=200,description="Updated budget ceiling")))]
pub(crate) async fn manage(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    command(s, c, treasury::MANAGE, StatusCode::OK).await
}
#[utoipa::path(get,path="/api/v1/treasury/calendar",tag="treasury",responses((status=200,description="Visible calendar cells with ordered requests and outstanding outflows")))]
pub(crate) async fn calendar(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    execute_query_view(s, c, treasury::CALENDAR, json!({})).await
}
#[utoipa::path(get,path="/api/v1/treasury/bdds-limits",tag="treasury",responses((status=200,description="Visible ceilings, commitments and expenditure")))]
pub(crate) async fn limits(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    execute_query_view(s, c, treasury::LIMITS, json!({})).await
}

pub(crate) async fn admit(
    state: &ApiState,
    ctx: &TenantCtx,
    method: &str,
    template: &str,
    path: &str,
    body: &mut Value,
    now: i64,
) -> Result<(), ProblemDetails> {
    if template == super::sibling_deals::PATH {
        return super::sibling_deals::admit(state, ctx, method, path, body, now).await;
    }
    super::assets::admit(state, ctx, method, template, path, body, now)?;
    super::primary_docs::admit(state, ctx, template, path, body, now)?;
    let ability = match (method, template) {
        ("POST", super::bank_payment_orders::ORDERS | super::bank_connections::QR) => {
            Some("bank.draft.create")
        }
        ("GET", super::bank_payment_orders::ORDER | "/api/v1/bank/connections") => {
            Some("bank.statement.read")
        }
        (
            "POST",
            super::bank_connections::WEBHOOK | super::bank_payment_orders::RECONCILE_STATUS,
        ) => Some("bank.statement.import_match"),
        (m, p) => super::bank_statements::ability(m, p).or_else(|| ability(m, p)),
    };
    if let Some(ability) = ability {
        let (_, denial) =
            state
                .authz
                .evaluate_and_record_trace(ctx, ability, &Default::default(), now)?;
        if let Some(problem) = denial {
            return Err(problem);
        }
        if ability != treasury::READ {
            aifina_treasury::adapters::bank::full_scope(ctx)?;
        }
        if template == APPROVAL {
            bind(state, ctx, path, body).await?;
        } else if template == REJECT_ESCALATION || template == RE_REVIEW {
            bind_path_req_id(path, body, "id")?;
        } else if template == REPLACE {
            bind_path_req_id(path, body, "sourceRequestId")?;
        }
    }
    Ok(())
}
