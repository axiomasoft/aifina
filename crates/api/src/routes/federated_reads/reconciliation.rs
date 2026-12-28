//! Read-only reconciliation comparison endpoint implementing `reconciliation.comparison.v1` (`C67b`, `Z307`, `Z311`).
//!
//! Enforces the C67a contract: independent reconciliation permission (holding only `ledger.entry.read`
//! is insufficient), exact `OUR_MINUS_COUNTERPARTY` integer minor math, `NO_COUNTERPARTY_DATA` without
//! zero substitution, and strict `periodHidden`/`rowsHidden` on `403` refusals.

use super::{
    check_ability, check_proxyma_profile, permissions_version, require_ctx,
    verify_live_policy_epoch,
};
use crate::{ApiState, middleware::PipelineRequestContext, wire::jcs_json_response};
use axum::{
    extract::{Extension, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use aifina_bridges::sibling::uuid_v7;
use aifina_core::{BusinessDate, CurrencyCode, PartyId, PrefixedUlid};
use aifina_ports::QueryRequest;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) const PATH: &str = "/federated/v1/reconciliation/compare";
pub(crate) const COMPARISON_VIEW: &str = "reconciliation.comparison.v1";
pub(crate) const CONTRACT_VERSION: &str = "reconciliation.comparison.v1";
pub(crate) const REQUIRED_CAPABILITY: &str = "aifina.reconciliation.read";
pub(crate) const REQUIRED_RECON_ABILITY: &str = "report.statutory.read";
pub(crate) const REQUIRED_BASIS_ABILITY: &str = "doc.primary.read";
pub(crate) const SIGN_RULE: &str = "OUR_MINUS_COUNTERPARTY";
pub(crate) const ROLLBACK_TO: &str = "reports.reconciliation.v1";
pub(crate) const NO_COUNTERPARTY_MSG: &str = "Нет данных для сравнения";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ReconciliationCompareRequest {
    #[serde(default)]
    pub(crate) expected_org_id: Option<String>,
    pub(crate) company_ref: String,
    pub(crate) party_id: String,
    pub(crate) contract_id: String,
    #[serde(default)]
    pub(crate) book_code: Option<String>,
    pub(crate) period_start: String,
    pub(crate) period_end: String,
    pub(crate) time_zone: String,
    pub(crate) currency: String,
    #[serde(default)]
    pub(crate) pinned_watermark: Option<String>,
}

fn recon_problem(
    status: StatusCode,
    code: &str,
    detail: &str,
    rights_version: &str,
    policy_epoch: u64,
    period_hidden: bool,
    recovery_action: &str,
) -> Response {
    jcs_json_response(
        status,
        &json!({
            "contractVersion": CONTRACT_VERSION,
            "kind": "problem",
            "status": status.as_u16(),
            "code": code,
            "detail": detail,
            "requiredCapability": REQUIRED_CAPABILITY,
            "rightsVersion": rights_version,
            "policyEpoch": policy_epoch.max(1),
            "periodHidden": period_hidden,
            "rowsHidden": true,
            "recoveryAction": recovery_action,
            "effectsCount": 0,
            "rollbackSupportedTo": ROLLBACK_TO,
        }),
        &[],
    )
}

fn parse_money(val: &Value, expected_ccy: &str) -> Result<i64, &'static str> {
    let obj = val.as_object().ok_or("money must be an object")?;
    let ccy = obj
        .get("currency")
        .and_then(Value::as_str)
        .ok_or("money missing currency")?;
    if ccy != expected_ccy {
        return Err("currency_mismatch");
    }
    obj.get("minor")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<i64>().ok())
        .ok_or("money minor must be an integer decimal string")
}

/// Read-only `GET` comparison handler matching accepted `C67c` consumer contract.
pub(crate) async fn get_handler(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    headers: HeaderMap,
    query: Result<Query<ReconciliationCompareRequest>, QueryRejection>,
) -> Response {
    handle_compare(
        state,
        pctx,
        headers,
        query
            .map(|Query(req)| req)
            .map_err(|e| format!("invalid reconciliation query parameters: {e}")),
    )
    .await
}

/// Strictly read-only comparison handler returning discrepancy basis rows under `reconciliation.comparison.v1`.
pub(crate) async fn handler(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    headers: HeaderMap,
) -> Response {
    let parsed = serde_json::from_value::<ReconciliationCompareRequest>(pctx.parsed_body.clone())
        .map_err(|e| format!("invalid reconciliation request: {e}"));
    handle_compare(state, pctx, headers, parsed).await
}

async fn handle_compare(
    state: Arc<ApiState>,
    pctx: PipelineRequestContext,
    headers: HeaderMap,
    parsed_req: Result<ReconciliationCompareRequest, String>,
) -> Response {
    let ctx = require_ctx(&pctx);
    let epoch = ctx.policy_epoch.max(1);
    let rights_version = permissions_version(ctx);

    if let Err(msg) = check_proxyma_profile(&headers) {
        return recon_problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.reconciliation.period_invalid",
            msg,
            &rights_version,
            epoch,
            false,
            "reselect_period_from_start",
        );
    }

    if let Err((status, _code, detail, live_ver)) = verify_live_policy_epoch(&state, ctx) {
        let live_epoch = state
            .explicit_policy_epoch(&ctx.org_id)
            .unwrap_or(epoch)
            .max(1);
        return recon_problem(
            status,
            "aifina.reconciliation.snapshot_stale",
            &detail,
            &live_ver,
            live_epoch,
            true,
            "reselect_period_from_start",
        );
    }

    // Independent reconciliation capability check: holding ledger.entry.read alone MUST fail closed.
    let has_recon = match check_ability(&state, ctx, REQUIRED_RECON_ABILITY) {
        Ok(ok) => ok,
        Err(e) => {
            return recon_problem(
                StatusCode::from_u16(e.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                "aifina.reconciliation.access_denied",
                &e.detail,
                &rights_version,
                epoch,
                true,
                "contact_admin",
            );
        }
    };
    let has_basis = check_ability(&state, ctx, REQUIRED_BASIS_ABILITY).unwrap_or(false);
    if !has_recon || !has_basis {
        return recon_problem(
            StatusCode::FORBIDDEN,
            "aifina.reconciliation.access_denied",
            "Право сверки (report.statutory.read + doc.primary.read) отсутствует; одного права на остаток недостаточно.",
            &rights_version,
            epoch,
            true,
            "contact_admin",
        );
    }

    let req = match parsed_req {
        Ok(r) => r,
        Err(msg) => {
            return recon_problem(
                StatusCode::UNPROCESSABLE_ENTITY,
                "aifina.reconciliation.period_invalid",
                &msg,
                &rights_version,
                epoch,
                false,
                "reselect_period_from_start",
            );
        }
    };

    if let Some(expected_org) = req.expected_org_id.as_deref()
        && expected_org != ctx.org_id.as_str()
    {
        return recon_problem(
            StatusCode::FORBIDDEN,
            "aifina.reconciliation.access_denied",
            "requested expectedOrgId does not match authenticated organization",
            &rights_version,
            epoch,
            true,
            "contact_admin",
        );
    }
    let book_code = req.book_code.as_deref().unwrap_or("RSBU");
    if book_code != "RSBU" {
        return recon_problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.reconciliation.period_invalid",
            "only bookCode RSBU is supported by reconciliation.comparison.v1",
            &rights_version,
            epoch,
            false,
            "reselect_period_from_start",
        );
    }
    if uuid_v7(&req.company_ref).is_err()
        || PartyId::parse(&req.party_id).is_err()
        || PrefixedUlid::parse(&req.contract_id).is_err()
    {
        return recon_problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.reconciliation.period_invalid",
            "companyRef must be UUIDv7, partyId pty_*, contractId ctr_*",
            &rights_version,
            epoch,
            false,
            "reselect_period_from_start",
        );
    }
    let (Ok(start), Ok(end)) = (
        BusinessDate::parse(&req.period_start),
        BusinessDate::parse(&req.period_end),
    ) else {
        return recon_problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.reconciliation.period_invalid",
            "periodStart and periodEnd must use ISO YYYY-MM-DD format",
            &rights_version,
            epoch,
            false,
            "reselect_period_from_start",
        );
    };
    if start > end || req.time_zone.trim().is_empty() {
        return recon_problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.reconciliation.period_invalid",
            "periodStart must be <= periodEnd and timeZone must be non-empty",
            &rights_version,
            epoch,
            false,
            "reselect_period_from_start",
        );
    }
    let Ok(currency) = CurrencyCode::parse(&req.currency) else {
        return recon_problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.reconciliation.currency_mismatch",
            "currency must be a valid ISO 4217 3-letter code",
            &rights_version,
            epoch,
            false,
            "fix_currency_filter",
        );
    };
    let ccy = currency.as_str();

    let page = match state
        .semantic_query
        .execute(
            ctx,
            QueryRequest {
                view_key: COMPARISON_VIEW.to_owned(),
                filters: json!({
                    "companyRef": req.company_ref,
                    "partyId": req.party_id,
                    "contractId": req.contract_id,
                    "bookCode": "RSBU",
                    "periodStart": req.period_start,
                    "periodEnd": req.period_end,
                    "timeZone": req.time_zone,
                    "currency": ccy,
                    "pinnedWatermark": req.pinned_watermark,
                }),
                cursor: None,
                limit: 50,
            },
        )
        .await
    {
        Ok(p) => p,
        Err(e) => {
            let status = StatusCode::from_u16(e.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
            let (code, period_hidden, action) = match status {
                StatusCode::FORBIDDEN => {
                    ("aifina.reconciliation.access_denied", true, "contact_admin")
                }
                StatusCode::NOT_FOUND => (
                    "aifina.reconciliation.not_found",
                    false,
                    "restore_pair_and_reselect_period",
                ),
                StatusCode::CONFLICT => (
                    "aifina.reconciliation.pair_link_missing",
                    false,
                    "setup_or_contact_admin",
                ),
                _ => (
                    "aifina.reconciliation.snapshot_stale",
                    false,
                    "reselect_period_from_start",
                ),
            };
            return recon_problem(
                status,
                code,
                &e.detail,
                &rights_version,
                epoch,
                period_hidden,
                action,
            );
        }
    };

    // Post-flight revocation check before returning any reconciliation rows (Z311).
    if let Err((status, _code, detail, live_ver)) = verify_live_policy_epoch(&state, ctx) {
        let live_epoch = state
            .explicit_policy_epoch(&ctx.org_id)
            .unwrap_or(epoch)
            .max(1);
        return recon_problem(
            status,
            "aifina.reconciliation.snapshot_stale",
            &detail,
            &live_ver,
            live_epoch,
            true,
            "reselect_period_from_start",
        );
    }
    if !check_ability(&state, ctx, REQUIRED_RECON_ABILITY).unwrap_or(false)
        || !check_ability(&state, ctx, REQUIRED_BASIS_ABILITY).unwrap_or(false)
    {
        return recon_problem(
            StatusCode::FORBIDDEN,
            "aifina.reconciliation.access_denied",
            "Право сверки было отозвано во время запроса; период и строки скрыты.",
            &rights_version,
            epoch,
            true,
            "contact_admin",
        );
    }

    let obj = match page.data.as_object() {
        Some(o) => o,
        None => {
            return recon_problem(
                StatusCode::NOT_FOUND,
                "aifina.reconciliation.not_found",
                "reconciliation comparison data is unavailable",
                &rights_version,
                epoch,
                false,
                "restore_pair_and_reselect_period",
            );
        }
    };

    if obj.get("pairLinked").and_then(Value::as_bool) == Some(false) {
        return recon_problem(
            StatusCode::CONFLICT,
            "aifina.reconciliation.pair_link_missing",
            "Стороны сверки не связаны однозначно; требуется настройка связи или обращение к администратору.",
            &rights_version,
            epoch,
            false,
            "setup_or_contact_admin",
        );
    }
    if let Some(data_org) = obj.get("orgId").and_then(Value::as_str)
        && data_org != ctx.org_id.as_str()
    {
        return recon_problem(
            StatusCode::NOT_FOUND,
            "aifina.reconciliation.not_found",
            "reconciliation pair not found",
            &rights_version,
            epoch,
            false,
            "restore_pair_and_reselect_period",
        );
    }
    if let Some(src_ccy) = obj.get("currency").and_then(Value::as_str)
        && src_ccy != ccy
    {
        return recon_problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.reconciliation.currency_mismatch",
            "Валюты источников различаются; вычитание запрещено.",
            &rights_version,
            epoch,
            false,
            "fix_currency_filter",
        );
    }

    let our_source = obj.get("ourSource").cloned().unwrap_or(Value::Null);
    let counterparty_source = obj
        .get("counterpartySource")
        .cloned()
        .unwrap_or(Value::Null);
    if counterparty_source.is_null() {
        return jcs_json_response(
            StatusCode::OK,
            &json!({
                "contractVersion": CONTRACT_VERSION,
                "kind": "comparison",
                "orgId": ctx.org_id.as_str(),
                "companyRef": req.company_ref,
                "partyId": req.party_id,
                "contractId": req.contract_id,
                "bookCode": "RSBU",
                "periodStart": req.period_start,
                "periodEnd": req.period_end,
                "timeZone": req.time_zone,
                "currency": ccy,
                "signRule": SIGN_RULE,
                "comparisonStatus": "NO_COUNTERPARTY_DATA",
                "requiredCapability": REQUIRED_CAPABILITY,
                "rightsVersion": rights_version,
                "policyEpoch": epoch,
                "ourSource": our_source,
                "counterpartySource": Value::Null,
                "rows": [],
                "totals": Value::Null,
                "displayMessage": NO_COUNTERPARTY_MSG,
                "effectsCount": 0,
                "rollbackSupportedTo": ROLLBACK_TO,
            }),
            &[],
        );
    }

    let raw_rows = obj
        .get("rows")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut our_total = 0_i64;
    let mut cp_total = 0_i64;
    let mut diff_total = 0_i64;
    let mut has_discrepancy = false;
    let mut out_rows = Vec::with_capacity(raw_rows.len());

    for row in raw_rows {
        let Some(row_ccy) = row.get("currency").and_then(Value::as_str) else {
            return recon_problem(
                StatusCode::UNPROCESSABLE_ENTITY,
                "aifina.reconciliation.currency_mismatch",
                "Строка сверки не содержит валюту; пропуск строки и вычитание запрещены.",
                &rights_version,
                epoch,
                false,
                "fix_currency_filter",
            );
        };
        if row_ccy != ccy {
            return recon_problem(
                StatusCode::UNPROCESSABLE_ENTITY,
                "aifina.reconciliation.currency_mismatch",
                "Валюта строки не совпадает с валютой сравнения; вычитание запрещено.",
                &rights_version,
                epoch,
                false,
                "fix_currency_filter",
            );
        }
        let Some(occurred) = row
            .get("occurredOn")
            .and_then(Value::as_str)
            .and_then(|s| BusinessDate::parse(s).ok())
        else {
            return recon_problem(
                StatusCode::UNPROCESSABLE_ENTITY,
                "aifina.reconciliation.period_invalid",
                "row occurredOn must be valid ISO YYYY-MM-DD",
                &rights_version,
                epoch,
                false,
                "reselect_period_from_start",
            );
        };
        if occurred < start || occurred > end {
            return recon_problem(
                StatusCode::UNPROCESSABLE_ENTITY,
                "aifina.reconciliation.period_invalid",
                "row occurredOn is outside requested period boundaries",
                &rights_version,
                epoch,
                false,
                "reselect_period_from_start",
            );
        }
        let our_amt = match row.get("ourAmount").map(|v| parse_money(v, ccy)) {
            Some(Ok(n)) => n,
            Some(Err("currency_mismatch")) => {
                return recon_problem(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "aifina.reconciliation.currency_mismatch",
                    "ourAmount currency mismatch",
                    &rights_version,
                    epoch,
                    false,
                    "fix_currency_filter",
                );
            }
            _ => {
                return recon_problem(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "aifina.reconciliation.period_invalid",
                    "invalid ourAmount money field",
                    &rights_version,
                    epoch,
                    false,
                    "reselect_period_from_start",
                );
            }
        };
        let cp_amt = match row.get("counterpartyAmount").map(|v| parse_money(v, ccy)) {
            Some(Ok(n)) => n,
            Some(Err("currency_mismatch")) => {
                return recon_problem(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "aifina.reconciliation.currency_mismatch",
                    "counterpartyAmount currency mismatch",
                    &rights_version,
                    epoch,
                    false,
                    "fix_currency_filter",
                );
            }
            _ => {
                return recon_problem(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "aifina.reconciliation.period_invalid",
                    "invalid counterpartyAmount money field",
                    &rights_version,
                    epoch,
                    false,
                    "reselect_period_from_start",
                );
            }
        };
        let Some(discrepancy) = our_amt.checked_sub(cp_amt) else {
            return recon_problem(
                StatusCode::CONFLICT,
                "aifina.reconciliation.snapshot_stale",
                "discrepancy arithmetic overflow",
                &rights_version,
                epoch,
                false,
                "reselect_period_from_start",
            );
        };
        if let Some(provided_diff) = row.get("discrepancy")
            && parse_money(provided_diff, ccy) != Ok(discrepancy)
        {
            return recon_problem(
                StatusCode::CONFLICT,
                "aifina.reconciliation.snapshot_stale",
                "source discrepancy violates OUR_MINUS_COUNTERPARTY sign rule",
                &rights_version,
                epoch,
                false,
                "reselect_period_from_start",
            );
        }
        let Some(next_our) = our_total.checked_add(our_amt) else {
            return recon_problem(
                StatusCode::CONFLICT,
                "aifina.reconciliation.snapshot_stale",
                "our total arithmetic overflow",
                &rights_version,
                epoch,
                false,
                "reselect_period_from_start",
            );
        };
        let Some(next_cp) = cp_total.checked_add(cp_amt) else {
            return recon_problem(
                StatusCode::CONFLICT,
                "aifina.reconciliation.snapshot_stale",
                "counterparty total arithmetic overflow",
                &rights_version,
                epoch,
                false,
                "reselect_period_from_start",
            );
        };
        let Some(next_diff) = diff_total.checked_add(discrepancy) else {
            return recon_problem(
                StatusCode::CONFLICT,
                "aifina.reconciliation.snapshot_stale",
                "discrepancy total arithmetic overflow",
                &rights_version,
                epoch,
                false,
                "reselect_period_from_start",
            );
        };
        our_total = next_our;
        cp_total = next_cp;
        diff_total = next_diff;
        if discrepancy != 0 {
            has_discrepancy = true;
        }
        out_rows.push(json!({
            "rowKey": row.get("rowKey").cloned().unwrap_or(Value::Null),
            "basisDocumentId": row.get("basisDocumentId").cloned().unwrap_or(Value::Null),
            "basisNumber": row.get("basisNumber").cloned().unwrap_or(Value::Null),
            "occurredOn": occurred.to_string(),
            "entryId": row.get("entryId").cloned().unwrap_or(Value::Null),
            "currency": ccy,
            "ourAmount": { "minor": our_amt.to_string(), "currency": ccy },
            "counterpartyAmount": { "minor": cp_amt.to_string(), "currency": ccy },
            "discrepancy": { "minor": discrepancy.to_string(), "currency": ccy },
            "signRule": SIGN_RULE,
        }));
    }

    let comparison_status = if has_discrepancy {
        "COMPARED_WITH_DISCREPANCIES"
    } else {
        "COMPARED_MATCHED"
    };

    jcs_json_response(
        StatusCode::OK,
        &json!({
            "contractVersion": CONTRACT_VERSION,
            "kind": "comparison",
            "orgId": ctx.org_id.as_str(),
            "companyRef": req.company_ref,
            "partyId": req.party_id,
            "contractId": req.contract_id,
            "bookCode": "RSBU",
            "periodStart": req.period_start,
            "periodEnd": req.period_end,
            "timeZone": req.time_zone,
            "currency": ccy,
            "signRule": SIGN_RULE,
            "comparisonStatus": comparison_status,
            "requiredCapability": REQUIRED_CAPABILITY,
            "rightsVersion": rights_version,
            "policyEpoch": epoch,
            "ourSource": our_source,
            "counterpartySource": counterparty_source,
            "rows": out_rows,
            "totals": {
                "ourClosing": { "minor": our_total.to_string(), "currency": ccy },
                "counterpartyClosing": { "minor": cp_total.to_string(), "currency": ccy },
                "totalDiscrepancy": { "minor": diff_total.to_string(), "currency": ccy },
            },
            "displayMessage": Value::Null,
            "effectsCount": 0,
            "rollbackSupportedTo": ROLLBACK_TO,
        }),
        &[],
    )
}

#[cfg(test)]
#[path = "reconciliation_tests.rs"]
mod tests;
