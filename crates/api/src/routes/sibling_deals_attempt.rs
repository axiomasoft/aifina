//! Read-only sibling draft attempt reconciliation by durable attempt key `k4` (`C49b`).
//!
//! Resolves `GET /api/v1/seams/sibling/deals/{dealUuid}/invoice-attempts/{attemptKey}` via
//! `SemanticQuery` without acquiring an S07 seat lease and without trusting caller session state
//! or echoed parameters. Separates:
//! - `committed` (`200`, `retryAllowed: false`) only when `O`, `D`, `B`, `k4`, `h4`, `d`, `q4` match
//! - `pending` (`202`, `retryAllowed: false`) when in-progress
//! - `confirmed_absent` (`200`, `retryAllowed: true`) only with explicit current-writer proof,
//!   excluded old delivery, and zero partial effects
//! - `unknown` (`202` / `503` / `404`, `retryAllowed: false`) on any outage, 404, or missing proof
//! - conflict / stale epoch (`409`, `retryAllowed: false`) on `B`/`h4` mismatch or `p7 -> p9` drift

use super::v2::{RECEIPT_SCHEMA_V2, is_sha256_hex};
use crate::{
    ApiState,
    middleware::{PipelineRequestContext, current_epoch_secs},
    wire::{ResponseMeta, SuccessEnvelope, jcs_json_response, jcs_problem_response},
};
use axum::{
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::Response,
};
use aifina_bridges::sibling::{deal, uuid_v7};
use aifina_core::{CommandReceiptId, DocumentId, ProblemDetails, TenantCtx};
use aifina_ports::QueryRequest;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// Read-only `SemanticQuery` view key for sibling draft attempt reconciliation (`C49b`).
pub(crate) const ATTEMPT_STATUS_VIEW: &str = "sibling.deal.attempt_status";

/// Query parameters for `GET /api/v1/seams/sibling/deals/{dealUuid}/invoice-attempts/{attemptKey}`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AttemptQuery {
    basis_key_sha256: Option<String>,
    body_digest_sha256: Option<String>,
    expected_policy_epoch: Option<u64>,
    schema_version: Option<String>,
}

pub(crate) fn validate_attempt_key(key: &str) -> Result<(), ProblemDetails> {
    if key.is_empty()
        || key.len() > 128
        || key != key.trim()
        || key.bytes().any(|b| b.is_ascii_control() || b == b'/')
    {
        return Err(deal::invalid("invalid attemptKey"));
    }
    Ok(())
}

fn unknown_problem(mut prob: ProblemDetails, reason: &str, live_epoch: u64) -> ProblemDetails {
    prob.hint = Some(
        json!({
            "outcome": "unknown",
            "retryAllowed": false,
            "reason": reason,
            "policyEpoch": live_epoch,
            "seatAcquired": false,
        })
        .to_string(),
    );
    prob
}

fn stale_epoch_problem(phase: &str, expected: u64, live: u64) -> ProblemDetails {
    let mut prob = ProblemDetails::from_code(
        "axioma.auth.policy_epoch_stale",
        "Stale policy epoch on attempt read; old response hidden.",
    )
    .with_status(409);
    prob.hint = Some(
        json!({
            "hidden": true,
            "phase": phase,
            "outcome": "unknown",
            "retryAllowed": false,
            "expectedPolicyEpoch": expected,
            "livePolicyEpoch": live,
            "seatAcquired": false,
        })
        .to_string(),
    );
    prob
}

fn attempt_conflict(detail: impl Into<String>, comparison: Value) -> ProblemDetails {
    let mut prob = ProblemDetails::from_code("aifina.sibling.attempt_conflict", detail.into())
        .with_status(409);
    prob.hint = Some(comparison.to_string());
    prob
}

fn check_read_rights_and_epoch(
    state: &ApiState,
    ctx: &TenantCtx,
    expected_epoch: Option<u64>,
    now_secs: i64,
    phase: &'static str,
) -> Result<u64, ProblemDetails> {
    let live_epoch = state
        .explicit_policy_epoch(&ctx.org_id)
        .unwrap_or(ctx.policy_epoch);
    if live_epoch == 0 {
        return Err(unknown_problem(
            aifina_bridges::sibling::unavailable("unknown live policy epoch"),
            "unknown_policy_epoch",
            0,
        ));
    }
    if ctx.policy_epoch != live_epoch {
        return Err(stale_epoch_problem(phase, ctx.policy_epoch, live_epoch));
    }
    if let Some(exp) = expected_epoch {
        state
            .sibling
            .write_guard
            .verify_receipt_read_without_seat(state, ctx, exp, now_secs)
            .map_err(|mut prob| {
                if prob.status == 409 {
                    prob = stale_epoch_problem(phase, exp, live_epoch);
                }
                prob
            })?;
    } else if let Some(prob) = state
        .authz
        .evaluate_and_record_trace(ctx, "doc.primary.read", &Default::default(), now_secs)?
        .1
    {
        return Err(prob);
    }
    Ok(live_epoch)
}

#[utoipa::path(
    get,
    path = "/api/v1/seams/sibling/deals/{dealUuid}/invoice-attempts/{attemptKey}",
    operation_id = "sibling_get_deal_invoice_attempt",
    tag = "sibling",
    security(("siblingToken"=[])),
    params(
        ("dealUuid" = String, Path),
        ("attemptKey" = String, Path),
        ("basisKeySha256" = Option<String>, Query),
        ("bodyDigestSha256" = Option<String>, Query),
        ("expectedPolicyEpoch" = Option<u64>, Query),
        ("schemaVersion" = Option<String>, Query)
    ),
    responses(
        (status = 200, description = "Verified committed receiptV2 or writer-proven confirmed absence"),
        (status = 202, description = "Pending or unknown outcome; retry is NOT allowed"),
        (status = 403, description = "Missing doc.primary.read or revoked access"),
        (status = 404, description = "Unknown or hidden deal/attempt (does NOT prove absence)"),
        (status = 409, description = "Stale policy epoch or B/h4 attempt conflict"),
        (status = 503, description = "Store or digest comparison unavailable (retry NOT allowed)")
    )
)]
pub(crate) async fn attempt_status(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path((deal_uuid, attempt_key)): Path<(String, String)>,
    query: Result<Query<AttemptQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let query = match query {
        Ok(Query(q)) => q,
        Err(e) => return jcs_problem_response(&deal::invalid(e)),
    };
    if let Err(prob) = uuid_v7(&deal_uuid).map_err(|_| deal::hidden()) {
        return jcs_problem_response(&unknown_problem(prob, "invalid_or_hidden_deal", 0));
    }
    if let Err(prob) = validate_attempt_key(&attempt_key) {
        return jcs_problem_response(&prob);
    }
    if let Some(ver) = query.schema_version.as_deref()
        && ver != RECEIPT_SCHEMA_V2
    {
        return jcs_problem_response(&deal::unsupported_schema_version(format!(
            "unsupported attempt schemaVersion '{ver}'; expected {RECEIPT_SCHEMA_V2}"
        )));
    }
    if let Some(b) = query.basis_key_sha256.as_deref()
        && !is_sha256_hex(b)
    {
        return jcs_problem_response(&deal::invalid(
            "basisKeySha256 must be lowercase 64-char hex",
        ));
    }
    if let Some(h4) = query.body_digest_sha256.as_deref()
        && !is_sha256_hex(h4)
    {
        return jcs_problem_response(&deal::invalid(
            "bodyDigestSha256 must be lowercase 64-char hex",
        ));
    }

    let now_secs = current_epoch_secs(&s);
    let entry_epoch = match check_read_rights_and_epoch(
        &s,
        &c.tenant_ctx,
        query.expected_policy_epoch,
        now_secs,
        "entry",
    ) {
        Ok(epoch) => epoch,
        Err(prob) => return jcs_problem_response(&prob),
    };

    let request = QueryRequest {
        view_key: ATTEMPT_STATUS_VIEW.into(),
        filters: json!({
            "dealUuid": deal_uuid,
            "attemptKey": attempt_key,
            "basisKeySha256": query.basis_key_sha256,
            "bodyDigestSha256": query.body_digest_sha256,
            "schemaVersion": RECEIPT_SCHEMA_V2,
        }),
        cursor: None,
        limit: 1,
    };
    let page = s.semantic_query.execute(&c.tenant_ctx, request).await;

    // Re-check live policy epoch and doc.primary.read AFTER async query so a mid-flight
    // p7 -> p9 transition or revocation hides the old response (Z292).
    let live_epoch = match check_read_rights_and_epoch(
        &s,
        &c.tenant_ctx,
        Some(entry_epoch),
        current_epoch_secs(&s),
        "delivery",
    ) {
        Ok(epoch) => epoch,
        Err(prob) => return jcs_problem_response(&prob),
    };

    let page = match page {
        Ok(p) => p,
        Err(prob) if prob.status == 404 => {
            return jcs_problem_response(&unknown_problem(
                deal::hidden(),
                "not_found_does_not_prove_absence",
                live_epoch,
            ));
        }
        Err(prob) if prob.status >= 500 => {
            return jcs_problem_response(&unknown_problem(
                aifina_bridges::sibling::unavailable("attempt status store unavailable"),
                "comparison_unavailable",
                live_epoch,
            ));
        }
        Err(prob) => return jcs_problem_response(&prob),
    };

    build_attempt_response(
        &c.tenant_ctx,
        &deal_uuid,
        &attempt_key,
        &query,
        &page.data,
        live_epoch,
    )
}

fn build_attempt_response(
    ctx: &TenantCtx,
    deal_uuid: &str,
    attempt_key: &str,
    query: &AttemptQuery,
    row: &Value,
    live_epoch: u64,
) -> Response {
    let Some(obj) = row.as_object() else {
        return jcs_problem_response(&unknown_problem(
            aifina_bridges::sibling::unavailable("malformed attempt status projection"),
            "comparison_unavailable",
            live_epoch,
        ));
    };
    // Enforce org O and deal D isolation with uniform 404 so foreign records never leak.
    if obj.get("orgId").and_then(Value::as_str) != Some(ctx.org_id.as_str())
        || obj.get("dealId").and_then(Value::as_str) != Some(deal_uuid)
    {
        return jcs_problem_response(&unknown_problem(
            deal::hidden(),
            "not_found_does_not_prove_absence",
            live_epoch,
        ));
    }
    if obj.get("attemptKey").and_then(Value::as_str) != Some(attempt_key) {
        return jcs_problem_response(&attempt_conflict(
            "Stored attemptKey does not match requested attemptKey.",
            json!({
                "outcome": "conflict",
                "retryAllowed": false,
                "seatAcquired": false,
            }),
        ));
    }

    match obj.get("outcome").and_then(Value::as_str) {
        Some("committed") => verify_committed(ctx, deal_uuid, attempt_key, query, obj, live_epoch),
        Some("pending") => {
            let data = json!({
                "schemaVersion": RECEIPT_SCHEMA_V2,
                "outcome": "pending",
                "retryAllowed": false,
                "orgId": ctx.org_id.as_str(),
                "dealId": deal_uuid,
                "attemptKey": attempt_key,
                "basisKeySha256": obj.get("basisKeySha256").cloned().unwrap_or(Value::Null),
                "policyEpoch": live_epoch,
                "seatAcquired": false,
            });
            envelope_response(StatusCode::ACCEPTED, ctx, None, live_epoch, data)
        }
        Some("confirmed_absent") => {
            verify_absent(ctx, deal_uuid, attempt_key, query, obj, live_epoch)
        }
        _ => {
            let data = json!({
                "schemaVersion": RECEIPT_SCHEMA_V2,
                "outcome": "unknown",
                "retryAllowed": false,
                "orgId": ctx.org_id.as_str(),
                "dealId": deal_uuid,
                "attemptKey": attempt_key,
                "policyEpoch": live_epoch,
                "seatAcquired": false,
            });
            envelope_response(StatusCode::ACCEPTED, ctx, None, live_epoch, data)
        }
    }
}

fn verify_committed(
    ctx: &TenantCtx,
    deal_uuid: &str,
    attempt_key: &str,
    query: &AttemptQuery,
    obj: &serde_json::Map<String, Value>,
    live_epoch: u64,
) -> Response {
    if obj.get("schemaVersion").and_then(Value::as_str) != Some(RECEIPT_SCHEMA_V2) {
        return jcs_problem_response(&unknown_problem(
            aifina_bridges::sibling::unavailable("incomplete non-v2 receipt cannot verify h4"),
            "comparison_unavailable",
            live_epoch,
        ));
    }
    let Some(stored_basis) = obj.get("basisKeySha256").and_then(Value::as_str) else {
        return jcs_problem_response(&unknown_problem(
            aifina_bridges::sibling::unavailable("missing stored basisKeySha256"),
            "comparison_unavailable",
            live_epoch,
        ));
    };
    let Some(stored_h4) = obj.get("bodyDigestSha256").and_then(Value::as_str) else {
        return jcs_problem_response(&unknown_problem(
            aifina_bridges::sibling::unavailable("missing stored bodyDigestSha256"),
            "comparison_unavailable",
            live_epoch,
        ));
    };
    if !is_sha256_hex(stored_basis) || !is_sha256_hex(stored_h4) {
        return jcs_problem_response(&unknown_problem(
            aifina_bridges::sibling::unavailable("malformed stored digest"),
            "comparison_unavailable",
            live_epoch,
        ));
    }
    let Some(req_h4) = query.body_digest_sha256.as_deref() else {
        return jcs_problem_response(&unknown_problem(
            ProblemDetails::from_code(
                "aifina.sibling.comparison_unavailable",
                "bodyDigestSha256 (h4) is required to verify a committed receipt; retry disallowed.",
            )
            .with_status(503),
            "h4_comparison_unavailable",
            live_epoch,
        ));
    };
    if let Some(req_basis) = query.basis_key_sha256.as_deref()
        && req_basis != stored_basis
    {
        return jcs_problem_response(&attempt_conflict(
            "Stored basisKeySha256 (B) disagrees with requested basis.",
            json!({
                "outcome": "conflict",
                "retryAllowed": false,
                "requestedBasisKeySha256": req_basis,
                "storedBasisKeySha256": stored_basis,
                "seatAcquired": false,
            }),
        ));
    }
    if req_h4 != stored_h4 {
        return jcs_problem_response(&attempt_conflict(
            "Stored bodyDigestSha256 (h4) disagrees with requested attempt digest.",
            json!({
                "outcome": "conflict",
                "retryAllowed": false,
                "basisKeySha256": stored_basis,
                "requestedBodyDigestSha256": req_h4,
                "storedBodyDigestSha256": stored_h4,
                "seatAcquired": false,
            }),
        ));
    }
    let Some(invoice_id) = obj
        .get("invoiceId")
        .and_then(Value::as_str)
        .and_then(|s| DocumentId::parse(s).ok())
    else {
        return jcs_problem_response(&unknown_problem(
            aifina_bridges::sibling::unavailable("malformed stored invoiceId"),
            "comparison_unavailable",
            live_epoch,
        ));
    };
    let Some(cmd_receipt_id) = obj
        .get("cmdReceiptId")
        .and_then(Value::as_str)
        .and_then(|s| CommandReceiptId::parse(s).ok())
    else {
        return jcs_problem_response(&unknown_problem(
            aifina_bridges::sibling::unavailable("malformed stored cmdReceiptId"),
            "comparison_unavailable",
            live_epoch,
        ));
    };
    let Some(doc_ver) = obj
        .get("documentVersion")
        .and_then(Value::as_i64)
        .filter(|&v| v >= 1)
    else {
        return jcs_problem_response(&unknown_problem(
            aifina_bridges::sibling::unavailable("malformed stored documentVersion"),
            "comparison_unavailable",
            live_epoch,
        ));
    };
    let Some(state) = obj
        .get("state")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return jcs_problem_response(&unknown_problem(
            aifina_bridges::sibling::unavailable("missing stored state"),
            "comparison_unavailable",
            live_epoch,
        ));
    };

    let data = json!({
        "schemaVersion": RECEIPT_SCHEMA_V2,
        "outcome": "committed",
        "retryAllowed": false,
        "digestVerified": true,
        "orgId": ctx.org_id.as_str(),
        "dealId": deal_uuid,
        "basisKeySha256": stored_basis,
        "attemptKey": attempt_key,
        "bodyDigestSha256": stored_h4,
        "state": state,
        "documentVersion": doc_ver,
        "invoiceId": invoice_id.to_string(),
        "cmdReceiptId": cmd_receipt_id.to_string(),
        "policyEpoch": live_epoch,
        "seatAcquired": false,
    });
    envelope_response(
        StatusCode::OK,
        ctx,
        Some(cmd_receipt_id.to_string()),
        live_epoch,
        data,
    )
}

fn verify_absent(
    ctx: &TenantCtx,
    deal_uuid: &str,
    attempt_key: &str,
    query: &AttemptQuery,
    obj: &serde_json::Map<String, Value>,
    live_epoch: u64,
) -> Response {
    let proven_absent = obj.get("confirmedAbsent").and_then(Value::as_bool) == Some(true);
    let old_excluded = obj.get("oldDeliveryExcluded").and_then(Value::as_bool) == Some(true);
    let writer_current = obj.get("writerCurrent").and_then(Value::as_bool) == Some(true);
    let partial_zero = obj.get("partialEffectsCount").and_then(Value::as_u64) == Some(0);
    let epoch_ok = obj.get("policyEpoch").and_then(Value::as_u64) == Some(live_epoch);
    let basis_ok = match (
        query.basis_key_sha256.as_deref(),
        obj.get("basisKeySha256").and_then(Value::as_str),
    ) {
        (Some(req_b), Some(row_b)) => req_b == row_b,
        (Some(_), None) => false,
        (None, _) => true,
    };

    if !(proven_absent && old_excluded && writer_current && partial_zero && epoch_ok && basis_ok) {
        let data = json!({
            "schemaVersion": RECEIPT_SCHEMA_V2,
            "outcome": "unknown",
            "retryAllowed": false,
            "orgId": ctx.org_id.as_str(),
            "dealId": deal_uuid,
            "attemptKey": attempt_key,
            "oldDeliveryExcluded": old_excluded,
            "writerCurrent": writer_current,
            "partialEffectsCount": obj.get("partialEffectsCount").cloned().unwrap_or(Value::Null),
            "policyEpoch": live_epoch,
            "seatAcquired": false,
        });
        return envelope_response(StatusCode::ACCEPTED, ctx, None, live_epoch, data);
    }

    let data = json!({
        "schemaVersion": RECEIPT_SCHEMA_V2,
        "outcome": "confirmed_absent",
        "retryAllowed": true,
        "oldDeliveryExcluded": true,
        "writerCurrent": true,
        "partialEffectsCount": 0,
        "orgId": ctx.org_id.as_str(),
        "dealId": deal_uuid,
        "attemptKey": attempt_key,
        "basisKeySha256": obj.get("basisKeySha256").cloned().unwrap_or(Value::Null),
        "policyEpoch": live_epoch,
        "seatAcquired": false,
    });
    envelope_response(StatusCode::OK, ctx, None, live_epoch, data)
}

fn envelope_response(
    status: StatusCode,
    ctx: &TenantCtx,
    cmd_receipt_id: Option<String>,
    policy_epoch: u64,
    data: Value,
) -> Response {
    let env = SuccessEnvelope {
        data,
        meta: ResponseMeta {
            request_id: ctx.correlation_id.to_string(),
            cmd_receipt_id,
            policy_epoch,
            idempotency_replayed: false,
            next_cursor: None,
        },
    };
    jcs_json_response(status, &env, &[])
}

/// Read-only SQLite lookup backing `ATTEMPT_STATUS_VIEW` in `SiblingSqliteSemanticQuery`.
/// Never acquires a seat lease and never treats absence as `confirmed_absent` (returns 404).
pub(crate) async fn read_sqlite_attempt(
    host: &aifina_store_sqlite::standalone_db_opener::SqliteLifecycleHost,
    ctx: &TenantCtx,
    filters: &Value,
) -> Result<aifina_ports::QueryPage, ProblemDetails> {
    let org = ctx.org_id.as_str().to_owned();
    let attempt_key = filters["attemptKey"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let row = host
        .with_reader(move |conn| {
            use aifina_store_sqlite::rusqlite::{OptionalExtension, params};
            let res = conn
                .query_row(
                    "SELECT command_type, status, result_json FROM cmd_receipt WHERE org_id=?1 AND idempotency_key=?2",
                    params![org, attempt_key],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| e.to_string());
            Ok(res)
        })
        .await
        .map_err(aifina_bridges::sibling::unavailable)?
        .map_err(aifina_bridges::sibling::unavailable)?;

    let Some((command_type, status, raw_json)) = row else {
        return Err(deal::hidden());
    };
    if command_type != deal::CREATE {
        return Err(attempt_conflict(
            "attemptKey is bound to a different command.",
            json!({"outcome": "conflict", "retryAllowed": false, "seatAcquired": false}),
        ));
    }
    if status != "COMPLETED" {
        // Never echo caller-supplied dealUuid: require a stored dealId binding or fail closed
        // with uniform 404 so a foreign IN_PROGRESS attempt is never disclosed (C49B-B1).
        let Some(stored) = raw_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        else {
            return Err(deal::hidden());
        };
        let payload = stored
            .get("data")
            .filter(|v| v.is_object())
            .unwrap_or(&stored);
        let Some(stored_deal_id) = payload
            .get("dealId")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        else {
            return Err(deal::hidden());
        };
        let outcome = if status == "IN_PROGRESS" {
            "pending"
        } else {
            "unknown"
        };
        return Ok(aifina_ports::QueryPage {
            data: json!({
                "outcome": outcome,
                "orgId": ctx.org_id.as_str(),
                "dealId": stored_deal_id,
                "attemptKey": filters["attemptKey"],
                "basisKeySha256": payload.get("basisKeySha256").cloned().unwrap_or(Value::Null),
            }),
            next_cursor: None,
        });
    }
    let Some(raw) = raw_json else {
        return Err(aifina_bridges::sibling::unavailable(
            "committed receipt missing body",
        ));
    };
    let parsed: Value = serde_json::from_str(&raw).map_err(aifina_bridges::sibling::unavailable)?;
    let data = if parsed.get("schemaVersion").and_then(Value::as_str) == Some(RECEIPT_SCHEMA_V2) {
        parsed
    } else if parsed
        .get("data")
        .and_then(|d| d.get("schemaVersion"))
        .and_then(Value::as_str)
        == Some(RECEIPT_SCHEMA_V2)
    {
        parsed["data"].clone()
    } else {
        return Err(ProblemDetails::from_code(
            "aifina.sibling.comparison_unavailable",
            "stored legacy receipt lacks v2 digest metadata",
        )
        .with_status(503));
    };
    let mut out = data;
    if let Some(obj) = out.as_object_mut() {
        obj.insert("outcome".to_owned(), json!("committed"));
        obj.insert("orgId".to_owned(), json!(ctx.org_id.as_str()));
    }
    Ok(aifina_ports::QueryPage {
        data: out,
        next_cursor: None,
    })
}

#[cfg(test)]
#[path = "sibling_deals_attempt_tests.rs"]
mod tests;
