//! Bank routes share the native bridge's command and query registry.
pub(crate) mod attempts;
use super::{bank_connections::enqueue, personas::execute_query_view};
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
    wire::jcs_problem_response,
};
use axum::{
    Router,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use aifina_core::{PaymentId, ProblemDetails};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use aifina_treasury::adapters::bank::statement;

const SYNC: &str = "/api/v1/bank/connections/{conn_id}/sync";
const IMPORT: &str = "/api/v1/bank/statements/import-file";
const LIST: &str = "/api/v1/bank/transactions";
const CATEGORIZE: &str = "/api/v1/bank/transactions/{tx_id}/categorize";
const ARTICLE_REVISE: &str = "/api/v1/bank/transactions/{tx_id}/article";
const MOVEMENTS: &str = "/api/v1/bank/statements/movements";
const DISPUTES: &str = "/api/v1/bank/statements/disputes";
const DISPUTE_GET: &str = "/api/v1/bank/statements/disputes/{dispute_id}";
const DISPUTE_DECIDE: &str = "/api/v1/bank/statements/disputes/{dispute_id}/decide";
const SELECTION_REVIEWS: &str = "/api/v1/bank/statements/selection-reviews";
const SELECTION_REVIEW_COMPARE: &str =
    "/api/v1/bank/statements/selection-reviews/{reviewId}/compare";
const SELECTION_ACCEPTS: &str = "/api/v1/bank/statements/selection-accepts";
const SELECTION_ACCEPT_GET: &str = "/api/v1/bank/statements/selection-accepts/{intentKey}";
const POSTING_QUEUES: &str = "/api/v1/bank/statements/posting-queues";
const POSTING_QUEUE_GET: &str = "/api/v1/bank/statements/posting-queues/{intentKey}";
const POSTING_BATCHES: &str = "/api/v1/bank/statements/posting-batches";
const POSTING_BATCH_GET: &str = "/api/v1/bank/statements/posting-batches/{intentKey}";

pub(crate) fn ability(method: &str, path: &str) -> Option<&'static str> {
    super::scenario::ability(method, path)
        .or_else(|| attempts::ability(method, path))
        .or(match (method, path) {
            ("POST", SYNC | IMPORT | DISPUTES) => Some("bank.statement.import_match"),
            ("POST", POSTING_BATCHES) => Some("doc.primary.post"),
            (
                "POST",
                CATEGORIZE
                | ARTICLE_REVISE
                | DISPUTE_DECIDE
                | SELECTION_REVIEWS
                | SELECTION_ACCEPTS
                | POSTING_QUEUES
                | super::bank_acquiring::RECONCILE,
            ) => Some("bank.statement.post"),
            ("POST", SELECTION_REVIEW_COMPARE) => Some("bank.statement.read"),
            (
                "GET",
                LIST
                | MOVEMENTS
                | DISPUTE_GET
                | SELECTION_ACCEPT_GET
                | POSTING_QUEUE_GET
                | POSTING_BATCH_GET
                | super::bank_acquiring::BATCH,
            ) => Some("bank.statement.read"),
            _ => None,
        })
}
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(SYNC, post(sync))
        .route(IMPORT, post(import_file))
        .route(LIST, get(transactions))
        .route(CATEGORIZE, post(categorize))
        .route(ARTICLE_REVISE, post(revise_article))
        .route(MOVEMENTS, get(movements))
        .route(DISPUTES, post(open_dispute))
        .route(DISPUTE_GET, get(read_dispute))
        .route(DISPUTE_DECIDE, post(decide_dispute))
        .route(SELECTION_REVIEWS, post(create_selection_review))
        .route(SELECTION_REVIEW_COMPARE, post(compare_selection_review))
        .route(SELECTION_ACCEPTS, post(accept_selection_review))
        .route(SELECTION_ACCEPT_GET, get(read_selection_accept))
        .route(POSTING_QUEUES, post(enqueue_posting_queue))
        .route(POSTING_QUEUE_GET, get(read_posting_queue))
        .route(POSTING_BATCHES, post(post_batch))
        .route(POSTING_BATCH_GET, get(read_posting_batch))
        .merge(attempts::router())
}

pub(crate) fn bind_path(
    ctx: &mut PipelineRequestContext,
    key: &str,
    id: PaymentId,
) -> Result<(), ProblemDetails> {
    if ctx.parsed_body.is_null() {
        ctx.parsed_body = json!({});
    }
    let body = ctx.parsed_body.as_object_mut().ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "expected bank command object",
        )
        .with_status(422)
    })?;
    if body.insert(key.into(), json!(id)).is_some() {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "bank resource ID supplied twice",
        )
        .with_status(422));
    }
    Ok(())
}

#[utoipa::path(post,path="/api/v1/bank/connections/{conn_id}/sync", operation_id="bank_connection_sync",tag="bank",request_body(content=Object,description="account20 and inclusive period {start,end}"),params(("conn_id"=String,Path),("Idempotency-Key"=String,Header)),responses((status=202,description="Statement pull queued")))]
pub(crate) async fn sync(
    State(state): State<Arc<ApiState>>,
    Extension(mut ctx): Extension<PipelineRequestContext>,
    Path(id): Path<PaymentId>,
) -> Response {
    if let Err(e) = bind_path(&mut ctx, "connectionId", id) {
        return jcs_problem_response(&e);
    }
    enqueue(state, ctx, statement::SYNC).await
}

#[utoipa::path(post,path="/api/v1/bank/statements/import-file",tag="bank",request_body(content=Object,description="connectionId, format (CLIENT_BANK or CAMT), period {start,end}, fileBase64"),params(("Idempotency-Key"=String,Header)),responses((status=200,description="Per-account import receipts and unknown accounts")))]
pub(crate) async fn import_file(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(state, ctx, statement::IMPORT, StatusCode::OK, |_| json!({})).await
}

#[utoipa::path(get,path="/api/v1/bank/transactions",tag="bank",responses((status=200,description="Organization statement transactions")))]
pub(crate) async fn transactions(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response {
    execute_query_view(state, ctx, statement::TRANSACTIONS, json!({})).await
}

#[utoipa::path(post,path="/api/v1/bank/transactions/{tx_id}/categorize",tag="bank",params(("tx_id"=String,Path),("Idempotency-Key"=String,Header)),responses((status=200,description="Accounting draft bound to the source entry")))]
pub(crate) async fn categorize(
    State(state): State<Arc<ApiState>>,
    Extension(mut ctx): Extension<PipelineRequestContext>,
    Path(id): Path<PaymentId>,
) -> Response {
    if let Err(e) = bind_path(&mut ctx, "txId", id.clone()) {
        return jcs_problem_response(&e);
    }
    let prediction = aifina_treasury::adapters::bank::model::Prediction::request(
        state.semantic_query.as_ref(),
        &ctx.tenant_ctx,
        &id,
    )
    .await;
    let command =
        dispatch_idempotent_command(state, ctx, statement::CATEGORIZE, StatusCode::OK, |_| {
            json!({})
        });
    match prediction {
        Some(prediction) => prediction.run(command).await,
        None => command.await,
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MovementsQuery {
    account_id: String,
    start: String,
    end: String,
    #[serde(default)]
    expected_snapshot_version: Option<u64>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    focus_tx_id: Option<String>,
    #[serde(default)]
    include_sources: Option<bool>,
}

/// Scoped statement movement history with append-only source provenance.
pub(crate) async fn movements(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Query(q): Query<MovementsQuery>,
) -> Response {
    let mut filters = json!({
        "accountId": q.account_id,
        "period": { "start": q.start, "end": q.end },
    });
    if let Some(obj) = filters.as_object_mut() {
        if let Some(v) = q.expected_snapshot_version {
            obj.insert("expectedSnapshotVersion".into(), json!(v));
        }
        if let Some(c) = q.cursor {
            obj.insert("cursor".into(), json!(c));
        }
        if let Some(l) = q.limit {
            obj.insert("limit".into(), json!(l));
        }
        if let Some(f) = q.focus_tx_id {
            obj.insert("focusTxId".into(), json!(f));
        }
        if let Some(s) = q.include_sources {
            obj.insert("includeSources".into(), json!(s));
        }
    }
    execute_query_view(state, ctx, statement::MOVEMENTS, filters).await
}

/// Open a durable dispute record bound to a staged source line.
pub(crate) async fn open_dispute(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(state, ctx, statement::DISPUTE_OPEN, StatusCode::OK, |_| {
        json!({})
    })
    .await
}

/// Read a single dispute record within the authenticated organization and role.
pub(crate) async fn read_dispute(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(id): Path<PaymentId>,
) -> Response {
    execute_query_view(
        state,
        ctx,
        statement::DISPUTE_READ,
        json!({ "disputeId": id }),
    )
    .await
}

/// Append a human-authored article revision without mutating the bank fact or creating a draft.
pub(crate) async fn revise_article(
    State(state): State<Arc<ApiState>>,
    Extension(mut ctx): Extension<PipelineRequestContext>,
    Path(id): Path<PaymentId>,
) -> Response {
    if let Err(e) = bind_path(&mut ctx, "txId", id) {
        return jcs_problem_response(&e);
    }
    dispatch_idempotent_command(
        state,
        ctx,
        statement::ARTICLE_REVISE,
        StatusCode::OK,
        |_| json!({}),
    )
    .await
}

/// Apply an append-only human decision to an existing dispute record.
pub(crate) async fn decide_dispute(
    State(state): State<Arc<ApiState>>,
    Extension(mut ctx): Extension<PipelineRequestContext>,
    Path(id): Path<PaymentId>,
) -> Response {
    if let Err(e) = bind_path(&mut ctx, "disputeId", id) {
        return jcs_problem_response(&e);
    }
    dispatch_idempotent_command(
        state,
        ctx,
        statement::DISPUTE_DECIDE,
        StatusCode::OK,
        |_| json!({}),
    )
    .await
}

/// Create an immutable statement selection review snapshot without creating drafts or postings (`bank.statement.post`).
#[utoipa::path(post,path="/api/v1/bank/statements/selection-reviews",tag="bank",request_body(content=Object,description="connectionId, accountId, period, criterion, intentKey, proposals, createdAtMs"),params(("Idempotency-Key"=String,Header)),responses((status=200,description="Immutable selection review snapshot"),(status=403,description="Missing bank.statement.post or scope violation"),(status=409,description="Idempotency payload mismatch")))]
pub(crate) async fn create_selection_review(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        state,
        ctx,
        statement::SELECTION_REVIEW_CREATE,
        StatusCode::OK,
        |v| json!({ "aggregateId": v["reviewId"] }),
    )
    .await
}

/// Compare a saved selection review snapshot against current proposals and DB rows (`bank.statement.read`).
#[utoipa::path(post,path="/api/v1/bank/statements/selection-reviews/{reviewId}/compare",tag="bank",request_body(content=Object,description="currentProposals array"),params(("reviewId"=String,Path)),responses((status=200,description="Selection review drift comparison report"),(status=403,description="Missing bank.statement.read or review outside org scope")))]
pub(crate) async fn compare_selection_review(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(review_id): Path<PaymentId>,
) -> Response {
    let mut filters = if ctx.parsed_body.is_object() {
        ctx.parsed_body.clone()
    } else {
        json!({})
    };
    if let Some(obj) = filters.as_object_mut() {
        obj.insert("reviewId".into(), json!(review_id));
    }
    execute_query_view(state, ctx, statement::SELECTION_REVIEW_COMPARE, filters).await
}

/// Accept only unchanged rows from a saved selection review snapshot (`bank.statement.post`).
#[utoipa::path(post,path="/api/v1/bank/statements/selection-accepts",tag="bank",request_body(content=Object,description="reviewId, expectedSnapshotDigest, intentKey, optional selectedTxIds, currentProposals, decidedAtMs"),params(("Idempotency-Key"=String,Header)),responses((status=200,description="Durable per-row acceptance outcomes without drafts or postings"),(status=403,description="Missing bank.statement.post or revoked authority"),(status=409,description="Snapshot mismatch, attach forbidden, or batch disabled")))]
pub(crate) async fn accept_selection_review(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        state,
        ctx,
        statement::SELECTION_ACCEPT,
        StatusCode::OK,
        |v| json!({ "aggregateId": v["intentKey"] }),
    )
    .await
}

/// Read-only durable status of a selection acceptance intent (`bank.statement.read`).
#[utoipa::path(get,path="/api/v1/bank/statements/selection-accepts/{intentKey}",tag="bank",params(("intentKey"=String,Path)),responses((status=200,description="Durable selection acceptance record"),(status=403,description="Missing bank.statement.read or outside caller scope")))]
pub(crate) async fn read_selection_accept(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(intent_key): Path<String>,
) -> Response {
    execute_query_view(
        state,
        ctx,
        statement::SELECTION_ACCEPT_STATUS,
        json!({ "intentKey": intent_key }),
    )
    .await
}

/// Hand off accepted bank statement decisions into the accounting draft queue (`bank.statement.post`).
#[utoipa::path(post,path="/api/v1/bank/statements/posting-queues",tag="bank",request_body(content=Object,description="Queue intentKey, acceptIntentKeys, optional selectedTxIds/expectedDraftIds and queuedAtMs"),params(("Idempotency-Key"=String,Header)),responses((status=200,description="Durable posting queue record without creating journal entries"),(status=403,description="Missing bank.statement.post or revoked authority"),(status=409,description="Document link conflict or posting queue disabled")))]
pub(crate) async fn enqueue_posting_queue(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        state,
        ctx,
        statement::POSTING_QUEUE_ENQUEUE,
        StatusCode::OK,
        |v| json!({ "aggregateId": v["intentKey"] }),
    )
    .await
}

/// Read-only status and linked drafts for a statement posting queue (`bank.statement.read`).
#[utoipa::path(get,path="/api/v1/bank/statements/posting-queues/{intentKey}",tag="bank",params(("intentKey"=String,Path)),responses((status=200,description="Durable posting queue record and linked drafts"),(status=403,description="Missing bank.statement.read, missing queue in org, or revoked authority")))]
pub(crate) async fn read_posting_queue(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(intent_key): Path<String>,
) -> Response {
    execute_query_view(
        state,
        ctx,
        statement::POSTING_QUEUE_STATUS,
        json!({ "intentKey": intent_key }),
    )
    .await
}

/// Execute or resume a confirmed bank statement batch posting run (`doc.primary.post`).
#[utoipa::path(post,path="/api/v1/bank/statements/posting-batches",tag="bank",request_body(content=Object,description="Confirmed queue items, canonical JCS digest and intentKey"),params(("Idempotency-Key"=String,Header)),responses((status=200,description="Batch posting record with per-row durable outcomes"),(status=403,description="Missing doc.primary.post or revoked authority"),(status=409,description="Digest mismatch or posting batch stopped")))]
pub(crate) async fn post_batch(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        state,
        ctx,
        statement::POSTING_BATCH_POST,
        StatusCode::OK,
        |v| json!({ "aggregateId": v["intentKey"] }),
    )
    .await
}

/// Read-only status and per-row history for a confirmed posting batch (`bank.statement.read`).
#[utoipa::path(get,path="/api/v1/bank/statements/posting-batches/{intentKey}",tag="bank",params(("intentKey"=String,Path)),responses((status=200,description="Durable posting batch record and per-row outcomes"),(status=403,description="Missing bank.statement.read or revoked authority"),(status=404,description="Posting batch not found")))]
pub(crate) async fn read_posting_batch(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(intent_key): Path<String>,
) -> Response {
    execute_query_view(
        state,
        ctx,
        statement::POSTING_BATCH_STATUS,
        json!({ "intentKey": intent_key }),
    )
    .await
}

#[cfg(test)]
mod posting_contract_tests {
    use super::*;
    use aifina_docs::storage::posting_batch::BatchRowOutcome;

    #[test]
    fn posting_queue_and_batch_abilities_match_command_registry() {
        assert_eq!(
            ability("POST", SELECTION_REVIEWS),
            Some("bank.statement.post")
        );
        assert_eq!(
            ability("POST", SELECTION_REVIEW_COMPARE),
            Some("bank.statement.read")
        );
        assert_eq!(
            ability("POST", SELECTION_ACCEPTS),
            Some("bank.statement.post")
        );
        assert_eq!(
            ability("GET", SELECTION_ACCEPT_GET),
            Some("bank.statement.read")
        );
        assert_eq!(ability("POST", POSTING_QUEUES), Some("bank.statement.post"));
        assert_eq!(
            ability("GET", POSTING_QUEUE_GET),
            Some("bank.statement.read")
        );
        assert_eq!(ability("POST", POSTING_BATCHES), Some("doc.primary.post"));
        assert_eq!(
            ability("GET", POSTING_BATCH_GET),
            Some("bank.statement.read")
        );
    }

    #[test]
    fn batch_row_outcome_serializes_snake_case_fields() {
        let posted = serde_json::to_value(BatchRowOutcome::Posted {
            posting_group_id: "grp_1".into(),
            journal_entry_id: "jrn_1".into(),
            sealed_entry_count: 2,
            posted_revision: 3,
        })
        .expect("serialize posted outcome");
        assert_eq!(posted["kind"], "posted");
        assert_eq!(posted["posting_group_id"], "grp_1");
        assert_eq!(posted["journal_entry_id"], "jrn_1");
        assert_eq!(posted["sealed_entry_count"], 2);
        assert_eq!(posted["posted_revision"], 3);

        let drift = serde_json::to_value(BatchRowOutcome::VersionDrift {
            expected_revision: 2,
            actual_revision: Some(4),
        })
        .expect("serialize version drift outcome");
        assert_eq!(drift["kind"], "version_drift");
        assert_eq!(drift["expected_revision"], 2);
        assert_eq!(drift["actual_revision"], 4);
    }
}
