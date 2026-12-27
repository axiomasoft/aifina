//! Read-only HTTP seams for deal settlement snapshot v2 and movement history v2 (`C56c`).
//!
//! Dispatches exclusively through `SemanticQuery` under the F1 delegated-read profile,
//! preserving legacy/v1 routes unchanged and returning RFC 8785 JCS JSON with zero side effects.

use std::sync::Arc;

use axum::{
    extract::{Extension, Path, Query, State},
    response::Response,
};
use serde::Deserialize;
use serde_json::json;

use aifina_bridges::sibling::{
    deal::{self, F1_MAX_PAGE_LIMIT, hidden, invalid, unsupported_schema_version},
    denied,
    settlement_v2::{
        MAX_BATCH_DEAL_LIMIT, MAX_SNAPSHOT_V2_PAGE_LIMIT, SETTLEMENT_BATCH_SNAPSHOT_V2_VIEW,
        SETTLEMENT_HISTORY_V2_VIEW, SETTLEMENT_SCHEMA_VERSION_V2, SETTLEMENT_SNAPSHOT_V2_VIEW,
        SETTLEMENT_SUBSCRIPTION_CHANGES_V1_VIEW, SETTLEMENT_SUBSCRIPTION_SNAPSHOT_V1_VIEW,
    },
    uuid_v7,
};
use aifina_core::{CurrencyCode, DocumentId, ProblemDetails, TenantCtx};
use aifina_ports::QueryRequest;

use crate::{
    ApiState,
    middleware::{
        PipelineRequestContext, authentication::wire::VerifiedF1Read, current_epoch_secs,
    },
    wire::jcs_problem_response,
};

/// Route path for deal settlement snapshot v2 (`GET`).
pub(crate) const SNAPSHOT_V2_PATH: &str =
    "/api/v1/seams/sibling/deals/{dealUuid}/settlement-snapshot";
/// Route path for bounded batch deal settlement snapshots v2 (`POST`, read-only, `C59a`).
pub(crate) const BATCH_SNAPSHOT_V2_PATH: &str =
    "/api/v1/seams/sibling/deals/settlement-snapshots/batch";
/// Route path for subscription snapshot boundary `H` (`POST`, read-only, `C61c`).
pub(crate) const SUBSCRIPTION_SNAPSHOT_V1_PATH: &str =
    "/api/v1/seams/sibling/deals/settlement-subscriptions/snapshot";
/// Route path for active subscription change tail (`POST`, read-only, `C61c`).
pub(crate) const SUBSCRIPTION_CHANGES_V1_PATH: &str =
    "/api/v1/seams/sibling/deals/settlement-subscriptions/changes";
const SUBSCRIPTION_STREAM_CODE_V1: &str = "deal_settlement_projection_v1";
const MIN_SUBSCRIPTION_READER_V1: &str = "1.0";
/// Route path for invoice settlement movement history v2 (`GET`).
pub(crate) const HISTORY_V2_PATH: &str =
    "/api/v1/seams/sibling/deals/{dealUuid}/invoices/{invoiceId}/settlement-history";

/// Separate authz ability required in addition to `doc.primary.read` for movement history (`C56d`).
pub(crate) const HISTORY_READ_ABILITY: &str = "ledger.entry.read";

/// Returns `true` when the active session holds the separate settlement-history read ability.
pub(crate) fn has_history_read_ability(
    state: &ApiState,
    ctx: &TenantCtx,
    now: i64,
) -> Result<bool, ProblemDetails> {
    Ok(state
        .authz
        .evaluate_and_record_trace(ctx, HISTORY_READ_ABILITY, &Default::default(), now)?
        .1
        .is_none())
}

/// Returns `403` without disclosing any payment, movement, or reversal details.
pub(crate) fn forbidden_history_access() -> ProblemDetails {
    denied().with_hint(
        "Contact your organization administrator to grant ledger.entry.read for settlement history access.",
    )
}

fn strip_history_action_from_snapshot(data: &mut serde_json::Value) {
    if let Some(items) = data
        .get_mut("items")
        .and_then(serde_json::Value::as_array_mut)
    {
        for item in items {
            if let Some(actions) = item
                .get_mut("allowedActions")
                .and_then(serde_json::Value::as_array_mut)
            {
                actions.retain(|a| a.as_str() != Some("history"));
            }
        }
    }
}

fn strip_history_action_from_batch(data: &mut serde_json::Value) {
    if let Some(snaps) = data
        .get_mut("snapshots")
        .and_then(serde_json::Value::as_array_mut)
    {
        for snap in snaps {
            strip_history_action_from_snapshot(snap);
        }
    }
}

/// Closed JSON request body for bounded batch deal settlement snapshots v2 (`C59a`).
///
/// Rejects unknown fields (`orgId`, `nowMs`, `sourceMs`, `externalSystem`, mutations) with `422`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct BatchSettlementV2Request {
    deal_uuids: Vec<String>,
    cursor: Option<String>,
    previous_cursor: Option<String>,
    limit: Option<u32>,
    currency: Option<String>,
    snapshot: Option<String>,
    schema_version: Option<String>,
}

fn validate_batch_request(
    req: &BatchSettlementV2Request,
) -> Result<(Vec<String>, u32, Option<CurrencyCode>), ProblemDetails> {
    if let Some(ver) = req.schema_version.as_deref()
        && ver != SETTLEMENT_SCHEMA_VERSION_V2
    {
        return Err(unsupported_schema_version(format!(
            "unsupported settlement schemaVersion '{ver}'; expected {SETTLEMENT_SCHEMA_VERSION_V2}"
        )));
    }
    if req.deal_uuids.is_empty() || req.deal_uuids.len() > MAX_BATCH_DEAL_LIMIT as usize {
        return Err(invalid("dealUuids length must be between 1 and 50"));
    }
    let mut normalized = Vec::with_capacity(req.deal_uuids.len());
    for raw in &req.deal_uuids {
        let parsed = uuid_v7(raw).map_err(|_| invalid("each dealUuid must be a valid UUIDv7"))?;
        normalized.push(parsed.to_string());
    }
    let limit = req.limit.unwrap_or(MAX_BATCH_DEAL_LIMIT);
    if !(1..=MAX_BATCH_DEAL_LIMIT).contains(&limit) {
        return Err(invalid("limit must be between 1 and 50"));
    }
    let currency = req
        .currency
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| CurrencyCode::parse(s).map_err(|_| invalid("invalid currency")))
        .transpose()?;
    Ok((normalized, limit, currency))
}

/// Closed query parameter struct for v2 snapshot and history endpoints.
///
/// Rejects unknown parameters (including `nowMs`, `sourceMs`, `externalSystem`) so callers
/// cannot spoof staleness timestamps or identity namespaces.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SettlementV2Query {
    cursor: Option<String>,
    previous_cursor: Option<String>,
    limit: Option<u32>,
    currency: Option<String>,
    snapshot: Option<String>,
    settlement_version: Option<String>,
    schema_version: Option<String>,
}

fn validate_common_query(
    q: &SettlementV2Query,
) -> Result<(u32, Option<CurrencyCode>), ProblemDetails> {
    if let Some(ver) = q.schema_version.as_deref()
        && ver != SETTLEMENT_SCHEMA_VERSION_V2
    {
        return Err(unsupported_schema_version(format!(
            "unsupported settlement schemaVersion '{ver}'; expected {SETTLEMENT_SCHEMA_VERSION_V2}"
        )));
    }
    let limit = q.limit.unwrap_or(F1_MAX_PAGE_LIMIT);
    if !(1..=MAX_SNAPSHOT_V2_PAGE_LIMIT).contains(&limit) {
        return Err(invalid("limit must be between 1 and 50"));
    }
    let currency = q
        .currency
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| CurrencyCode::parse(s).map_err(|_| invalid("invalid currency")))
        .transpose()?;
    Ok((limit, currency))
}

/// Barrier-5 admission check for settlement v2 read routes (`snapshot`, `batch`, `history`).
pub(super) fn admit_v2(
    state: &ApiState,
    ctx: &TenantCtx,
    method: &str,
    template: &str,
    path: &str,
    now: i64,
    f1_read: Option<&VerifiedF1Read>,
) -> Result<(), ProblemDetails> {
    let (expected_method, expected_op) = match template {
        SNAPSHOT_V2_PATH => ("GET", "deals.settlement.snapshot_v2"),
        BATCH_SNAPSHOT_V2_PATH => ("POST", "deals.settlement.batch_snapshot_v2"),
        SUBSCRIPTION_SNAPSHOT_V1_PATH => ("POST", "deals.settlement.subscription_snapshot_v1"),
        SUBSCRIPTION_CHANGES_V1_PATH => ("POST", "deals.settlement.subscription_changes_v1"),
        _ => ("GET", "deals.settlement.history_v2"),
    };
    if method != expected_method || f1_read.is_none_or(|f1| f1.operation != expected_op) {
        return Err(
            denied().with_hint("Settlement v2 read seam requires F1 delegated read profile.")
        );
    }
    if state
        .authz
        .evaluate_and_record_trace(ctx, "doc.primary.read", &Default::default(), now)?
        .1
        .is_some()
    {
        return Err(deal::forbidden_invoice_access());
    }
    if template == HISTORY_V2_PATH && !has_history_read_ability(state, ctx, now)? {
        return Err(forbidden_history_access());
    }
    if matches!(
        template,
        BATCH_SNAPSHOT_V2_PATH | SUBSCRIPTION_SNAPSHOT_V1_PATH | SUBSCRIPTION_CHANGES_V1_PATH
    ) {
        return Ok(());
    }
    let mut segments = path.split('/').rev();
    let _leaf = segments.next().ok_or_else(hidden)?;
    if template == HISTORY_V2_PATH {
        let invoice_id = segments.next().ok_or_else(hidden)?;
        let _invoices = segments.next().ok_or_else(hidden)?;
        let deal_id = segments.next().ok_or_else(hidden)?;
        uuid_v7(deal_id).map_err(|_| hidden())?;
        DocumentId::parse(invoice_id).map_err(|_| hidden())?;
    } else {
        let deal_id = segments.next().ok_or_else(hidden)?;
        uuid_v7(deal_id).map_err(|_| hidden())?;
    }
    Ok(())
}

#[utoipa::path(
    get,
    path = "/api/v1/seams/sibling/deals/{dealUuid}/settlement-snapshot",
    operation_id = "sibling_deal_settlement_snapshot_v2",
    tag = "sibling",
    security(("siblingToken" = [])),
    params(
        ("dealUuid" = String, Path),
        ("cursor" = Option<String>, Query),
        ("previousCursor" = Option<String>, Query),
        ("limit" = Option<u32>, Query),
        ("currency" = Option<String>, Query),
        ("snapshot" = Option<String>, Query),
        ("settlementVersion" = Option<String>, Query),
        ("schemaVersion" = Option<String>, Query)
    ),
    responses(
        (status = 200, description = "Read-only settlement.snapshot.v2 via SemanticQuery"),
        (status = 403, description = "Missing doc.primary.read or F1 profile"),
        (status = 404, description = "Hidden or absent deal"),
        (status = 409, description = "Stale snapshot, currency mismatch, or repeated cursor"),
        (status = 422, description = "Unsupported schemaVersion or invalid query parameters")
    )
)]
pub(crate) async fn snapshot_v2(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    subject: Option<Extension<aifina_bridges::sibling::saga::Subject>>,
    f1: Option<Extension<VerifiedF1Read>>,
    Path(deal_uuid): Path<String>,
    query: Result<Query<SettlementV2Query>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Some(Extension(f1)) =
        f1.filter(|Extension(f)| f.operation == "deals.settlement.snapshot_v2")
    else {
        return jcs_problem_response(&denied());
    };
    let q = match query {
        Ok(Query(q)) => q,
        Err(e) => return jcs_problem_response(&invalid(e)),
    };
    let (limit, currency) = match validate_common_query(&q) {
        Ok(pair) => pair,
        Err(prob) => return jcs_problem_response(&prob),
    };
    let now_secs = current_epoch_secs(&s);
    let now_ms = now_secs.saturating_mul(1000);
    let can_read_history = has_history_read_ability(&s, &c.tenant_ctx, now_secs).unwrap_or(false);
    let mut filters = json!({
        "dealUuid": deal_uuid,
        "limit": limit,
        "mappingVersion": f1.binding.mapping_version,
        "assignmentEpoch": f1.binding.assignment_epoch,
        "nowMs": now_ms,
    });
    if let Some(Extension(subj)) = subject
        && !subj.external_system.is_empty()
    {
        filters["externalSystem"] = json!(subj.external_system);
    }
    if let Some(ref cur) = q.cursor {
        filters["cursor"] = json!(cur);
    }
    if let Some(ref prev) = q.previous_cursor {
        filters["previousCursor"] = json!(prev);
    }
    if let Some(ccy) = currency {
        filters["currency"] = json!(ccy.as_str());
    }
    if let Some(ref snap) = q.snapshot {
        filters["snapshot"] = json!(snap);
    }
    if let Some(ref sv) = q.settlement_version {
        filters["settlementVersion"] = json!(sv);
    }
    let request = QueryRequest {
        view_key: SETTLEMENT_SNAPSHOT_V2_VIEW.to_owned(),
        filters,
        cursor: q.cursor,
        limit,
    };
    let result = s
        .semantic_query
        .execute(&c.tenant_ctx, request)
        .await
        .map(|mut page| {
            if !can_read_history {
                strip_history_action_from_snapshot(&mut page.data);
            }
            page
        });
    crate::routes::personas::query_response(&c, result)
}

#[utoipa::path(
    get,
    path = "/api/v1/seams/sibling/deals/{dealUuid}/invoices/{invoiceId}/settlement-history",
    operation_id = "sibling_deal_settlement_history_v2",
    tag = "sibling",
    security(("siblingToken" = [])),
    params(
        ("dealUuid" = String, Path),
        ("invoiceId" = String, Path),
        ("cursor" = Option<String>, Query),
        ("previousCursor" = Option<String>, Query),
        ("limit" = Option<u32>, Query),
        ("currency" = Option<String>, Query),
        ("snapshot" = Option<String>, Query),
        ("settlementVersion" = Option<String>, Query),
        ("schemaVersion" = Option<String>, Query)
    ),
    responses(
        (status = 200, description = "Read-only settlement.history.v2 via SemanticQuery"),
        (status = 403, description = "Missing doc.primary.read, ledger.entry.read, or F1 profile"),
        (status = 404, description = "Hidden or absent deal/invoice"),
        (status = 409, description = "Stale snapshot, currency mismatch, or repeated cursor"),
        (status = 422, description = "Unsupported schemaVersion or invalid query parameters")
    )
)]
pub(crate) async fn history_v2(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    subject: Option<Extension<aifina_bridges::sibling::saga::Subject>>,
    f1: Option<Extension<VerifiedF1Read>>,
    Path((deal_uuid, invoice_id)): Path<(String, String)>,
    query: Result<Query<SettlementV2Query>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Some(Extension(f1)) =
        f1.filter(|Extension(f)| f.operation == "deals.settlement.history_v2")
    else {
        return jcs_problem_response(&denied());
    };
    let q = match query {
        Ok(Query(q)) => q,
        Err(e) => return jcs_problem_response(&invalid(e)),
    };
    let (limit, currency) = match validate_common_query(&q) {
        Ok(pair) => pair,
        Err(prob) => return jcs_problem_response(&prob),
    };
    let now_secs = current_epoch_secs(&s);
    match has_history_read_ability(&s, &c.tenant_ctx, now_secs) {
        Ok(true) => {}
        Ok(false) => return jcs_problem_response(&forbidden_history_access()),
        Err(prob) => return jcs_problem_response(&prob),
    }
    let now_ms = now_secs.saturating_mul(1000);
    let mut filters = json!({
        "dealUuid": deal_uuid,
        "invoiceId": invoice_id,
        "limit": limit,
        "mappingVersion": f1.binding.mapping_version,
        "assignmentEpoch": f1.binding.assignment_epoch,
        "nowMs": now_ms,
    });
    if let Some(Extension(subj)) = subject
        && !subj.external_system.is_empty()
    {
        filters["externalSystem"] = json!(subj.external_system);
    }
    if let Some(ref cur) = q.cursor {
        filters["cursor"] = json!(cur);
    }
    if let Some(ref prev) = q.previous_cursor {
        filters["previousCursor"] = json!(prev);
    }
    if let Some(ccy) = currency {
        filters["currency"] = json!(ccy.as_str());
    }
    if let Some(ref snap) = q.snapshot {
        filters["snapshot"] = json!(snap);
    }
    if let Some(ref sv) = q.settlement_version {
        filters["settlementVersion"] = json!(sv);
    }
    let request = QueryRequest {
        view_key: SETTLEMENT_HISTORY_V2_VIEW.to_owned(),
        filters,
        cursor: q.cursor,
        limit,
    };
    crate::routes::personas::query_response(
        &c,
        s.semantic_query.execute(&c.tenant_ctx, request).await,
    )
}

#[utoipa::path(
    post,
    path = "/api/v1/seams/sibling/deals/settlement-snapshots/batch",
    operation_id = "sibling_deal_settlement_batch_snapshot_v2",
    tag = "sibling",
    security(("siblingToken" = [])),
    request_body(content = Object, description = "Bounded read-only batch request (dealUuids 1..=50, limit 1..=50, optional cursor, previousCursor, currency, snapshot, schemaVersion)"),
    responses(
        (status = 200, description = "Read-only settlement.batch_snapshot.v2 via SemanticQuery"),
        (status = 403, description = "Missing doc.primary.read or F1 profile"),
        (status = 409, description = "Stale batch snapshot, currency mismatch, or repeated cursor"),
        (status = 422, description = "Unsupported schemaVersion, >50 dealUuids, or invalid fields")
    )
)]
pub(crate) async fn batch_snapshot_v2(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    subject: Option<Extension<aifina_bridges::sibling::saga::Subject>>,
    f1: Option<Extension<VerifiedF1Read>>,
) -> Response {
    let Some(Extension(f1)) =
        f1.filter(|Extension(f)| f.operation == "deals.settlement.batch_snapshot_v2")
    else {
        return jcs_problem_response(&denied());
    };
    let req: BatchSettlementV2Request = match serde_json::from_value(c.parsed_body.clone()) {
        Ok(r) => r,
        Err(e) => return jcs_problem_response(&invalid(e)),
    };
    let (deal_uuids, limit, currency) = match validate_batch_request(&req) {
        Ok(triple) => triple,
        Err(prob) => return jcs_problem_response(&prob),
    };
    let now_secs = current_epoch_secs(&s);
    let now_ms = now_secs.saturating_mul(1000);
    let can_read_history = has_history_read_ability(&s, &c.tenant_ctx, now_secs).unwrap_or(false);
    let mut filters = json!({
        "dealUuids": deal_uuids,
        "limit": limit,
        "mappingVersion": f1.binding.mapping_version,
        "assignmentEpoch": f1.binding.assignment_epoch,
        "nowMs": now_ms,
    });
    if let Some(Extension(subj)) = subject
        && !subj.external_system.is_empty()
    {
        filters["externalSystem"] = json!(subj.external_system);
    }
    if let Some(ref cur) = req.cursor {
        filters["cursor"] = json!(cur);
    }
    if let Some(ref prev) = req.previous_cursor {
        filters["previousCursor"] = json!(prev);
    }
    if let Some(ccy) = currency {
        filters["currency"] = json!(ccy.as_str());
    }
    if let Some(ref snap) = req.snapshot {
        filters["snapshot"] = json!(snap);
    }
    let request = QueryRequest {
        view_key: SETTLEMENT_BATCH_SNAPSHOT_V2_VIEW.to_owned(),
        filters,
        cursor: req.cursor,
        limit,
    };
    let result = s
        .semantic_query
        .execute(&c.tenant_ctx, request)
        .await
        .map(|mut page| {
            if !can_read_history {
                strip_history_action_from_batch(&mut page.data);
            }
            page
        });
    crate::routes::personas::query_response(&c, result)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SubscriptionSnapshotV1Request {
    deal_uuid: String,
    subscription_id: String,
    stream_code: String,
    reader_version: String,
    consumer_restore_generation: u64,
    currency: Option<String>,
    limit: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SubscriptionChangesV1Request {
    cursor: String,
    stream_code: String,
    reader_version: String,
    consumer_restore_generation: u64,
    limit: Option<u32>,
}

fn check_subscription_stream_and_reader(
    stream_code: &str,
    reader_version: &str,
) -> Result<(), ProblemDetails> {
    if stream_code != SUBSCRIPTION_STREAM_CODE_V1 {
        return Err(ProblemDetails::from_code(
            "aifina.subscription.legacy_stream_rejected",
            format!(
                "Stream '{stream_code}' is excluded; expected '{SUBSCRIPTION_STREAM_CODE_V1}'."
            ),
        )
        .with_status(422)
        .with_hint("Use deal_settlement_projection_v1 or direct settlement.snapshot.v2 read."));
    }
    let parse_ver = |v: &str| -> Option<(u64, u64)> {
        let (maj, min) = v.split_once('.')?;
        Some((maj.parse().ok()?, min.parse().ok()?))
    };
    let ok = match (
        parse_ver(reader_version),
        parse_ver(MIN_SUBSCRIPTION_READER_V1),
    ) {
        (Some(rv), Some(mv)) => rv >= mv,
        _ => false,
    };
    if !ok {
        return Err(ProblemDetails::from_code(
            "aifina.subscription.unsupported_reader_version",
            format!(
                "Reader version '{reader_version}' is below minReaderVersion '{MIN_SUBSCRIPTION_READER_V1}'."
            ),
        )
        .with_status(426)
        .with_hint("Fall back to direct GET /api/v1/seams/sibling/deals/{dealUuid}/settlement-snapshot."));
    }
    Ok(())
}

#[utoipa::path(
    post,
    path = "/api/v1/seams/sibling/deals/settlement-subscriptions/snapshot",
    operation_id = "sibling_deal_settlement_subscription_snapshot_v1",
    tag = "sibling",
    security(("siblingToken" = [])),
    request_body(content = Object, description = "Read-only subscription snapshot request at consistent boundary H"),
    responses(
        (status = 200, description = "Consistent snapshot at boundary H via SemanticQuery"),
        (status = 403, description = "Missing doc.primary.read, F1 profile, or inactive subscription"),
        (status = 409, description = "Assignment or restore generation mismatch"),
        (status = 422, description = "Legacy stream rejected or invalid fields"),
        (status = 426, description = "Incompatible N-1 reader version")
    )
)]
pub(crate) async fn subscription_snapshot_v1(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    subject: Option<Extension<aifina_bridges::sibling::saga::Subject>>,
    f1: Option<Extension<VerifiedF1Read>>,
) -> Response {
    let Some(Extension(f1)) =
        f1.filter(|Extension(f)| f.operation == "deals.settlement.subscription_snapshot_v1")
    else {
        return jcs_problem_response(&denied());
    };
    let req: SubscriptionSnapshotV1Request = match serde_json::from_value(c.parsed_body.clone()) {
        Ok(r) => r,
        Err(e) => return jcs_problem_response(&invalid(e)),
    };
    if let Err(prob) = check_subscription_stream_and_reader(&req.stream_code, &req.reader_version) {
        return jcs_problem_response(&prob);
    }
    if let Err(e) = uuid_v7(&req.deal_uuid) {
        return jcs_problem_response(&invalid(e));
    }
    if !req.subscription_id.starts_with("sub_") || req.subscription_id.len() < 12 {
        return jcs_problem_response(&invalid("invalid subscriptionId"));
    }
    if req.consumer_restore_generation == 0 {
        return jcs_problem_response(&invalid("consumerRestoreGeneration must be >= 1"));
    }
    let limit = req.limit.unwrap_or(MAX_SNAPSHOT_V2_PAGE_LIMIT);
    if !(1..=MAX_SNAPSHOT_V2_PAGE_LIMIT).contains(&limit) {
        return jcs_problem_response(&invalid("limit must be between 1 and 50"));
    }
    let currency = match req
        .currency
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| CurrencyCode::parse(s).map_err(|_| invalid("invalid currency")))
        .transpose()
    {
        Ok(c) => c,
        Err(prob) => return jcs_problem_response(&prob),
    };
    let now_secs = current_epoch_secs(&s);
    let now_ms = now_secs.saturating_mul(1000);
    let mut filters = json!({
        "dealUuid": req.deal_uuid,
        "subscriptionId": req.subscription_id,
        "streamCode": req.stream_code,
        "readerVersion": req.reader_version,
        "consumerRestoreGeneration": req.consumer_restore_generation,
        "limit": limit,
        "mappingVersion": f1.binding.mapping_version,
        "assignmentEpoch": f1.binding.assignment_epoch,
        "nowMs": now_ms,
    });
    if let Some(Extension(subj)) = subject
        && !subj.external_system.is_empty()
    {
        filters["externalSystem"] = json!(subj.external_system);
    }
    if let Some(ccy) = currency {
        filters["currency"] = json!(ccy.as_str());
    }
    let request = QueryRequest {
        view_key: SETTLEMENT_SUBSCRIPTION_SNAPSHOT_V1_VIEW.to_owned(),
        filters,
        cursor: None,
        limit,
    };
    crate::routes::personas::query_response(
        &c,
        s.semantic_query.execute(&c.tenant_ctx, request).await,
    )
}

#[utoipa::path(
    post,
    path = "/api/v1/seams/sibling/deals/settlement-subscriptions/changes",
    operation_id = "sibling_deal_settlement_subscription_changes_v1",
    tag = "sibling",
    security(("siblingToken" = [])),
    request_body(content = Object, description = "Read-only active subscription change tail request"),
    responses(
        (status = 200, description = "Predecessor-linked change tail for active subscription"),
        (status = 403, description = "Missing doc.primary.read, F1 profile, or inactive/revoked subscription"),
        (status = 409, description = "Gap detected, body conflict, stale cursor, assignment or generation mismatch"),
        (status = 422, description = "Legacy stream rejected or invalid fields"),
        (status = 426, description = "Incompatible N-1 reader version")
    )
)]
pub(crate) async fn subscription_changes_v1(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    subject: Option<Extension<aifina_bridges::sibling::saga::Subject>>,
    f1: Option<Extension<VerifiedF1Read>>,
) -> Response {
    let Some(Extension(f1)) =
        f1.filter(|Extension(f)| f.operation == "deals.settlement.subscription_changes_v1")
    else {
        return jcs_problem_response(&denied());
    };
    let Some(Extension(subj)) = subject.filter(|Extension(sub)| !sub.external_system.is_empty())
    else {
        return jcs_problem_response(&denied());
    };
    let req: SubscriptionChangesV1Request = match serde_json::from_value(c.parsed_body.clone()) {
        Ok(r) => r,
        Err(e) => return jcs_problem_response(&invalid(e)),
    };
    if let Err(prob) = check_subscription_stream_and_reader(&req.stream_code, &req.reader_version) {
        return jcs_problem_response(&prob);
    }
    if req.cursor.trim().is_empty() {
        return jcs_problem_response(&invalid("cursor must be non-empty"));
    }
    if req.consumer_restore_generation == 0 {
        return jcs_problem_response(&invalid("consumerRestoreGeneration must be >= 1"));
    }
    let limit = req.limit.unwrap_or(MAX_SNAPSHOT_V2_PAGE_LIMIT);
    if !(1..=MAX_SNAPSHOT_V2_PAGE_LIMIT).contains(&limit) {
        return jcs_problem_response(&invalid("limit must be between 1 and 50"));
    }
    let filters = json!({
        "cursor": req.cursor,
        "streamCode": req.stream_code,
        "readerVersion": req.reader_version,
        "mappingVersion": f1.binding.mapping_version,
        "assignmentEpoch": f1.binding.assignment_epoch,
        "externalSystem": subj.external_system,
        "consumerRestoreGeneration": req.consumer_restore_generation,
        "limit": limit,
    });
    let request = QueryRequest {
        view_key: SETTLEMENT_SUBSCRIPTION_CHANGES_V1_VIEW.to_owned(),
        filters,
        cursor: Some(req.cursor),
        limit,
    };
    crate::routes::personas::query_response(
        &c,
        s.semantic_query.execute(&c.tenant_ctx, request).await,
    )
}

#[cfg(test)]
#[path = "sibling_settlement_v2_tests.rs"]
mod tests;
