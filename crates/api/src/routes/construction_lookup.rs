//! Read-only lookup for confirmed KS-2 act financial results without calling `POST ks_packages` (`C68c`, `Z308`, `Z311`).
#![forbid(unsafe_code)]

use crate::{
    ApiState,
    middleware::{PipelineRequestContext, current_epoch_secs},
    wire::jcs_json_response,
};
use axum::{
    extract::{Extension, Query, State},
    http::StatusCode,
    response::Response,
};
use aifina_bridges::sibling::uuid_v7;
use aifina_ports::QueryRequest;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) const KS_PACKAGE_LOOKUP_PATH: &str = "/api/v1/seams/construction/ks-packages/lookup";
pub(crate) const KS_PACKAGE_LOOKUP_VIEW: &str = "construction.ks_package_receipt.v2";
pub(crate) const REQUIRED_ABILITY: &str = "doc.primary.read";
const LOOKUP_SCHEMA: &str = "aifina.ks_package_lookup.v2";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct KsPackageLookupQuery {
    pub(crate) contract_uuid: String,
    pub(crate) stage_number: u32,
    #[serde(default)]
    pub(crate) ks2_act_id: Option<String>,
    #[serde(default)]
    pub(crate) revision_no: Option<u32>,
    #[serde(default)]
    pub(crate) basis_key_sha256: Option<String>,
    #[serde(default)]
    pub(crate) expected_org_id: Option<String>,
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn problem_response(
    status: StatusCode,
    code: &str,
    detail: &str,
    permissions_version: &str,
    return_target: &str,
) -> Response {
    jcs_json_response(
        status,
        &json!({
            "type": format!("urn:aifina:problem:{code}"),
            "title": code,
            "status": status.as_u16(),
            "code": code,
            "detail": detail,
            "permissionsVersion": permissions_version,
            "effectsCreated": 0,
            "returnTarget": return_target,
        }),
        &[],
    )
}

fn unverified_response(
    q: &KsPackageLookupQuery,
    act_id: &str,
    revision_no: u32,
    permissions_version: &str,
    return_target: &str,
) -> Response {
    jcs_json_response(
        StatusCode::OK,
        &json!({
            "schema": LOOKUP_SCHEMA,
            "status": "not_found_unverified",
            "provenLink": false,
            "contractUuid": q.contract_uuid,
            "stageNumber": q.stage_number,
            "ks2ActId": act_id,
            "revisionNo": revision_no,
            "basisKeySha256": Value::Null,
            "documentId": Value::Null,
            "cmdReceiptId": Value::Null,
            "postingJournalId": Value::Null,
            "permissionsVersion": permissions_version,
            "effectsCreated": 0,
            "returnTarget": return_target,
        }),
        &[],
    )
}

/// Strictly read-only handler returning the confirmed document and receipt for one `(ks2ActId, revisionNo)`
/// without invoking `POST ks_packages` or dispatching any write command.
pub(crate) async fn ks_package_lookup(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Query(q): Query<KsPackageLookupQuery>,
) -> Response {
    let ctx = &pctx.tenant_ctx;
    let permissions_version = format!("policy-epoch-{}", ctx.policy_epoch);
    let act_id_raw = q.ks2_act_id.as_deref().unwrap_or("");
    let return_target = if act_id_raw.is_empty() {
        format!(
            "construction.contract:{}:stage:{}",
            q.contract_uuid, q.stage_number
        )
    } else {
        format!("construction.ks2_act:{act_id_raw}")
    };

    // 1. Validate explicit org check before anything else.
    if let Some(expected_org) = q.expected_org_id.as_deref()
        && expected_org != ctx.org_id.as_str()
    {
        return problem_response(
            StatusCode::FORBIDDEN,
            "aifina.construction.org_scope_mismatch",
            "expectedOrgId does not match authenticated organization scope",
            &permissions_version,
            &return_target,
        );
    }

    // 2. Stage number alone cannot identify a revision: require ks2ActId + revisionNo.
    let Some(act_id) = q.ks2_act_id.as_deref().filter(|s| !s.trim().is_empty()) else {
        return problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.construction.stage_only_cannot_resolve_revision",
            "ks2ActId is required; stageNumber alone cannot identify an act revision",
            &permissions_version,
            &return_target,
        );
    };
    let Some(revision_no) = q.revision_no.filter(|&r| r >= 1) else {
        return problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.construction.stage_only_cannot_resolve_revision",
            "revisionNo >= 1 is required; stageNumber alone cannot identify an act revision",
            &permissions_version,
            &return_target,
        );
    };
    if uuid_v7(&q.contract_uuid).is_err() || uuid_v7(act_id).is_err() || q.stage_number == 0 {
        return problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.construction.invalid_lookup_identity",
            "contractUuid and ks2ActId must be UUIDv7 and stageNumber must be >= 1",
            &permissions_version,
            &return_target,
        );
    }
    if let Some(basis) = q.basis_key_sha256.as_deref()
        && !is_hex64(basis)
    {
        return problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.construction.invalid_basis_digest",
            "basisKeySha256 must be lowercase 64-hex SHA-256",
            &permissions_version,
            &return_target,
        );
    }

    // 3. Verify live policy epoch before touching authz or SemanticQuery.
    let live_epoch = state
        .explicit_policy_epoch(&ctx.org_id)
        .unwrap_or(ctx.policy_epoch);
    if ctx.policy_epoch != live_epoch {
        return problem_response(
            StatusCode::CONFLICT,
            "aifina.auth.policy_epoch_stale",
            "policy epoch changed before lookup; re-read the act",
            &format!("policy-epoch-{live_epoch}"),
            &return_target,
        );
    }

    // 4. Require doc.primary.read before touching SemanticQuery.
    let now = current_epoch_secs(&state);
    match state
        .authz
        .evaluate_and_record_trace(ctx, REQUIRED_ABILITY, &Default::default(), now)
    {
        Ok((_, None)) => {}
        Ok((_, Some(denial))) => {
            return problem_response(
                StatusCode::from_u16(denial.status).unwrap_or(StatusCode::FORBIDDEN),
                &denial.code,
                &denial.detail,
                &permissions_version,
                &return_target,
            );
        }
        Err(err) => {
            return problem_response(
                StatusCode::from_u16(err.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                &err.code,
                &err.detail,
                &permissions_version,
                &return_target,
            );
        }
    }

    // 5. Read-only SemanticQuery lookup (never calls POST ks_packages or CommandBus).
    let filters = json!({
        "contractUuid": q.contract_uuid,
        "stageNumber": q.stage_number,
        "ks2ActId": act_id,
        "revisionNo": revision_no,
        "basisKeySha256": q.basis_key_sha256,
    });
    let page = match state
        .semantic_query
        .execute(
            ctx,
            QueryRequest {
                view_key: KS_PACKAGE_LOOKUP_VIEW.to_owned(),
                filters,
                cursor: None,
                limit: 2,
            },
        )
        .await
    {
        Ok(p) => p,
        Err(err) => {
            return problem_response(
                StatusCode::from_u16(err.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                &err.code,
                &err.detail,
                &permissions_version,
                &return_target,
            );
        }
    };

    // Re-check live policy epoch after async query so a mid-flight epoch bump hides old results.
    let post_epoch = state
        .explicit_policy_epoch(&ctx.org_id)
        .unwrap_or(ctx.policy_epoch);
    if ctx.policy_epoch != post_epoch {
        return problem_response(
            StatusCode::CONFLICT,
            "aifina.auth.policy_epoch_stale",
            "policy epoch changed during lookup; re-read the act",
            &format!("policy-epoch-{post_epoch}"),
            &return_target,
        );
    }

    let empty = Vec::new();
    let rows = page
        .data
        .get("rows")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    if rows.is_empty() {
        return unverified_response(
            &q,
            act_id,
            revision_no,
            &permissions_version,
            &return_target,
        );
    }
    if rows.len() > 1 {
        return problem_response(
            StatusCode::CONFLICT,
            "aifina.construction.ambiguous_ks2_revision",
            "multiple records matched this act revision; explicit reconciliation required",
            &permissions_version,
            &return_target,
        );
    }

    let row = &rows[0];
    let row_org = row.get("orgId").and_then(Value::as_str);
    // Anti-oracle: foreign org row is never leaked.
    if row_org != Some(ctx.org_id.as_str()) {
        return unverified_response(
            &q,
            act_id,
            revision_no,
            &permissions_version,
            &return_target,
        );
    }

    let row_contract = row.get("contractUuid").and_then(Value::as_str);
    let row_stage = row.get("stageNumber").and_then(Value::as_u64);
    let row_act = row.get("ks2ActId").and_then(Value::as_str);
    let row_rev = row.get("revisionNo").and_then(Value::as_u64);
    let row_basis = row.get("basisKeySha256").and_then(Value::as_str);
    let basis_matches = q
        .basis_key_sha256
        .as_deref()
        .is_none_or(|expected| row_basis == Some(expected));

    if row_contract != Some(q.contract_uuid.as_str())
        || row_stage != Some(u64::from(q.stage_number))
        || row_act != Some(act_id)
        || row_rev != Some(u64::from(revision_no))
        || !basis_matches
    {
        return problem_response(
            StatusCode::CONFLICT,
            "aifina.construction.ks2_correlation_mismatch",
            "stored receipt does not match requested act revision or basisKeySha256",
            &permissions_version,
            &return_target,
        );
    }

    jcs_json_response(
        StatusCode::OK,
        &json!({
            "schema": LOOKUP_SCHEMA,
            "status": row.get("status").and_then(Value::as_str).unwrap_or("accepted"),
            "provenLink": true,
            "contractUuid": q.contract_uuid,
            "stageNumber": q.stage_number,
            "ks2ActId": act_id,
            "revisionNo": revision_no,
            "basisKeySha256": row.get("basisKeySha256").cloned().unwrap_or(Value::Null),
            "documentId": row.get("documentId").cloned().unwrap_or(Value::Null),
            "cmdReceiptId": row.get("cmdReceiptId").cloned().unwrap_or(Value::Null),
            "postingJournalId": row.get("postingJournalId").cloned().unwrap_or(Value::Null),
            "permissionsVersion": permissions_version,
            "effectsCreated": 0,
            "returnTarget": return_target,
        }),
        &[],
    )
}

#[cfg(test)]
#[path = "construction_lookup_tests.rs"]
mod tests;
