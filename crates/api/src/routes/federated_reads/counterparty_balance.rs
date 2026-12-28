//! Read-only SDUI counterparty open-items endpoint (`C66a`, `Z306`, `Z311`).
//!
//! Matches FlexCRM `ProxymaSiblingGateway::fetchCounterpartyBalanceSdui` and
//! `app-manifest.v2.json` (`POST /federated/v1/sdui/counterparty-balance`, `timeout_ms <= 1500`).
//! Groups open items strictly per currency without cross-currency aggregation and flags
//! `partialCoverage` whenever basis disclosure is incomplete or restricted.

use super::{
    check_ability, check_proxyma_profile, permissions_version, problem_response, require_ctx,
    utc_rfc3339_secs, verify_live_policy_epoch,
};
use crate::{
    ApiState,
    middleware::{PipelineRequestContext, current_epoch_secs},
    wire::jcs_json_response,
};
use axum::{
    extract::{Extension, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use aifina_bridges::sibling::uuid_v7;
use aifina_core::{BusinessDate, CurrencyCode, PartyId, PrefixedUlid};
use aifina_ports::QueryRequest;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

pub(crate) const PATH: &str = "/federated/v1/sdui/counterparty-balance";
pub(crate) const OPEN_ITEMS_VIEW: &str = "fin.open_items";
pub(crate) const PLACEMENT_CODE: &str = "aifina_counterparty_balance_widget";
pub(crate) const SDUI_SCHEMA_VERSION: &str = "2.0";
pub(crate) const REQUIRED_BALANCE_ABILITY: &str = "ledger.entry.read";
pub(crate) const REQUIRED_BASIS_ABILITY: &str = "doc.primary.read";
pub(crate) const MAX_TIMEOUT_MS: u64 = 1500;
const DEFAULT_PAGE_SIZE: u32 = 50;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CounterpartyBalanceRequest {
    pub(crate) counterparty_company_ref: String,
    #[serde(default)]
    pub(crate) as_of_date: Option<String>,
    #[serde(default)]
    pub(crate) party_id: Option<String>,
    #[serde(default)]
    pub(crate) contract_id: Option<String>,
    #[serde(default)]
    pub(crate) currencies: Option<Vec<String>>,
    #[serde(default)]
    pub(crate) expected_org_id: Option<String>,
    #[serde(default)]
    pub(crate) include_basis: Option<bool>,
}

struct CurrencyGroup {
    total_open_minor: i64,
    latest_date: Option<String>,
    partial_coverage: bool,
    hidden_basis_count: u64,
    items: Vec<Value>,
}

impl CurrencyGroup {
    fn new() -> Self {
        Self {
            total_open_minor: 0,
            latest_date: None,
            partial_coverage: false,
            hidden_basis_count: 0,
            items: Vec::new(),
        }
    }
}

fn is_valid_company_ref(raw: &str) -> bool {
    !raw.trim().is_empty() && (uuid_v7(raw).is_ok() || PrefixedUlid::parse(raw).is_ok())
}

fn parse_money_minor(val: &Value, expected_currency: &str) -> Option<i64> {
    let obj = val.as_object()?;
    if obj.get("currency").and_then(Value::as_str) != Some(expected_currency) {
        return None;
    }
    obj.get("minor")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<i64>().ok())
}

/// Read-only handler returning currency-segregated open positions for one company pair.
pub(crate) async fn handler(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    headers: HeaderMap,
) -> Response {
    let ctx = require_ctx(&pctx);
    let perm_version = permissions_version(ctx);
    let req: CounterpartyBalanceRequest = match serde_json::from_value(pctx.parsed_body.clone()) {
        Ok(r) => r,
        Err(e) => {
            return problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "aifina.federated.invalid_balance_request",
                &format!("invalid counterparty balance request: {e}"),
                &perm_version,
                "sales.company",
                false,
            );
        }
    };
    let return_target = format!("sales.company:{}", req.counterparty_company_ref);

    if let Err(msg) = check_proxyma_profile(&headers) {
        return problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.federated.invalid_proxyma_profile",
            msg,
            &perm_version,
            &return_target,
            false,
        );
    }
    if !is_valid_company_ref(&req.counterparty_company_ref) {
        return problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.federated.invalid_company_ref",
            "counterparty_company_ref must be a UUIDv7 or prefixed ULID",
            &perm_version,
            "sales.company",
            false,
        );
    }
    if let Some(expected_org) = req.expected_org_id.as_deref()
        && expected_org != ctx.org_id.as_str()
    {
        return problem_response(
            StatusCode::FORBIDDEN,
            "aifina.federated.org_scope_mismatch",
            "expected_org_id does not match authenticated organization",
            &perm_version,
            &return_target,
            false,
        );
    }
    let as_of_date = match req.as_of_date.as_deref() {
        Some(raw) => match BusinessDate::parse(raw) {
            Ok(d) => Some(d.to_string()),
            Err(_) => {
                return problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "aifina.federated.invalid_as_of_date",
                    "as_of_date must use ISO YYYY-MM-DD format",
                    &perm_version,
                    &return_target,
                    false,
                );
            }
        },
        None => None,
    };
    let party_id = match req.party_id.as_deref() {
        Some(raw) => match PartyId::parse(raw) {
            Ok(p) => Some(p),
            Err(_) => {
                return problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "aifina.federated.invalid_party_id",
                    "party_id must be a valid pty_ prefixed ULID",
                    &perm_version,
                    &return_target,
                    false,
                );
            }
        },
        None => None,
    };
    let contract_id = match req.contract_id.as_deref() {
        Some(raw) => match PrefixedUlid::parse(raw) {
            Ok(c) => Some(c),
            Err(_) => {
                return problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "aifina.federated.invalid_contract_id",
                    "contract_id must be a valid prefixed ULID",
                    &perm_version,
                    &return_target,
                    false,
                );
            }
        },
        None => None,
    };
    let currency_filter: Option<Vec<String>> = match req.currencies.as_ref() {
        Some(list) => {
            let mut out = Vec::with_capacity(list.len());
            for code in list {
                match CurrencyCode::parse(code) {
                    Ok(ccy) => out.push(ccy.as_str().to_owned()),
                    Err(_) => {
                        return problem_response(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            "aifina.federated.invalid_currency",
                            "currencies entries must be ISO 4217 3-letter codes",
                            &perm_version,
                            &return_target,
                            false,
                        );
                    }
                }
            }
            Some(out)
        }
        None => None,
    };

    if let Err((status, code, detail, live_ver)) = verify_live_policy_epoch(&state, ctx) {
        return problem_response(status, &code, &detail, &live_ver, &return_target, false);
    }

    let can_read_balance = match check_ability(&state, ctx, REQUIRED_BALANCE_ABILITY) {
        Ok(ok) => ok,
        Err(e) => {
            return problem_response(
                StatusCode::from_u16(e.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                &e.code,
                &e.detail,
                &perm_version,
                &return_target,
                false,
            );
        }
    };
    if !can_read_balance {
        return problem_response(
            StatusCode::FORBIDDEN,
            "aifina.federated.access_denied",
            "balance read permission is required for counterparty open items",
            &perm_version,
            &return_target,
            false,
        );
    }
    // Fail closed when no bound party_id is provided so we never run an unscoped org-wide
    // fin.open_items scan or aggregate unrelated counterparties (C66A-B1).
    let Some(party_id) = party_id else {
        return problem_response(
            StatusCode::CONFLICT,
            "aifina.federated.pair_link_missing",
            "counterparty pair link is missing or ambiguous; a bound party_id is required before reading balances",
            &perm_version,
            &return_target,
            false,
        );
    };
    let can_read_basis = check_ability(&state, ctx, REQUIRED_BASIS_ABILITY).unwrap_or(false);
    let include_basis = req.include_basis.unwrap_or(true) && can_read_basis;

    let mut filters = json!({
        "bookCode": "RSBU",
        "partyId": party_id.as_str(),
        "status": "OPEN",
        "pageSize": DEFAULT_PAGE_SIZE,
    });
    if let Some(obj) = filters.as_object_mut() {
        if let Some(c) = &contract_id {
            obj.insert("contractId".to_owned(), json!(c.as_str()));
        }
        if let Some(list) = &currency_filter
            && list.len() == 1
        {
            obj.insert("currency".to_owned(), json!(list[0]));
        }
    }

    let query_fut = state.semantic_query.execute(
        ctx,
        QueryRequest {
            view_key: OPEN_ITEMS_VIEW.to_owned(),
            filters,
            cursor: None,
            limit: DEFAULT_PAGE_SIZE,
        },
    );
    let page = match tokio::time::timeout(Duration::from_millis(MAX_TIMEOUT_MS), query_fut).await {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => {
            let status = StatusCode::from_u16(e.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
            let stale_allowed =
                status == StatusCode::SERVICE_UNAVAILABLE || status == StatusCode::GATEWAY_TIMEOUT;
            return problem_response(
                status,
                &e.code,
                &e.detail,
                &perm_version,
                &return_target,
                stale_allowed,
            );
        }
        Err(_) => {
            return problem_response(
                StatusCode::GATEWAY_TIMEOUT,
                "aifina.federated.balance_timeout_exceeded",
                "counterparty balance exceeded 1500ms budget; display stale authorized slice with age or unavailable notice",
                &perm_version,
                &return_target,
                true,
            );
        }
    };

    // Post-flight revocation check before disclosing any bytes from a delayed query (Z311).
    if let Err((status, code, detail, live_ver)) = verify_live_policy_epoch(&state, ctx) {
        return problem_response(status, &code, &detail, &live_ver, &return_target, false);
    }
    if !check_ability(&state, ctx, REQUIRED_BALANCE_ABILITY).unwrap_or(false) {
        return problem_response(
            StatusCode::FORBIDDEN,
            "aifina.federated.access_revoked",
            "balance read permission was revoked while awaiting response",
            &perm_version,
            &return_target,
            false,
        );
    }

    let now_secs = current_epoch_secs(&state);
    let fallback_captured_at = utc_rfc3339_secs(now_secs);
    let (rows, pair_linked, source_version, captured_at_utc, meta_partial) = match &page.data {
        Value::Array(arr) => (
            arr.as_slice(),
            true,
            "fin.open_items.v1",
            fallback_captured_at.as_str(),
            false,
        ),
        Value::Object(obj) => {
            let ref_matches = obj
                .get("counterpartyCompanyRef")
                .and_then(Value::as_str)
                .is_none_or(|r| r == req.counterparty_company_ref);
            let party_matches = obj
                .get("partyId")
                .and_then(Value::as_str)
                .is_none_or(|p| p == party_id.as_str());
            let linked = obj
                .get("pairLinked")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                && ref_matches
                && party_matches;
            let rows = obj
                .get("items")
                .or_else(|| obj.get("rows"))
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            let ver = obj
                .get("sourceVersion")
                .and_then(Value::as_str)
                .unwrap_or("fin.open_items.v1");
            let cap = obj
                .get("capturedAtUtc")
                .and_then(Value::as_str)
                .unwrap_or(fallback_captured_at.as_str());
            let partial = obj
                .get("partialCoverage")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            (rows, linked, ver, cap, partial)
        }
        _ => (
            &[][..],
            false,
            "fin.open_items.v1",
            fallback_captured_at.as_str(),
            false,
        ),
    };

    if !pair_linked {
        return problem_response(
            StatusCode::CONFLICT,
            "aifina.federated.pair_link_missing",
            "counterparty pair link is missing or ambiguous; restore the link before reading balances",
            &perm_version,
            &return_target,
            false,
        );
    }

    let truncated = page.next_cursor.is_some();
    let mut groups: BTreeMap<String, CurrencyGroup> = BTreeMap::new();
    let mut overall_partial = truncated || meta_partial || !can_read_basis;

    for row in rows {
        // Anti-oracle: never leak foreign org rows or rows lacking a matching orgId/partyId.
        if row.get("orgId").and_then(Value::as_str) != Some(ctx.org_id.as_str()) {
            continue;
        }
        if row.get("partyId").and_then(Value::as_str) != Some(party_id.as_str()) {
            continue;
        }
        if let Some(row_company_ref) = row.get("counterpartyCompanyRef").and_then(Value::as_str)
            && row_company_ref != req.counterparty_company_ref
        {
            continue;
        }
        if let Some(want_contract) = &contract_id
            && row.get("contractId").and_then(Value::as_str) != Some(want_contract.as_str())
        {
            continue;
        }
        let Some(ccy) = row
            .get("currency")
            .and_then(Value::as_str)
            .filter(|s| CurrencyCode::parse(s).is_ok())
        else {
            overall_partial = true;
            continue;
        };
        if let Some(filter) = &currency_filter
            && !filter.iter().any(|c| c == ccy)
        {
            continue;
        }
        let econ_date = row.get("economicDate").and_then(Value::as_str);
        if let (Some(limit_date), Some(row_date)) = (as_of_date.as_deref(), econ_date)
            && row_date > limit_date
        {
            continue;
        }
        let entry = groups
            .entry(ccy.to_owned())
            .or_insert_with(CurrencyGroup::new);
        if truncated || meta_partial {
            entry.partial_coverage = true;
        }
        let basis_hidden = row.get("hidden").and_then(Value::as_bool).unwrap_or(false)
            || row.get("basisAllowed").and_then(Value::as_bool) == Some(false)
            || !can_read_basis;
        if basis_hidden {
            entry.partial_coverage = true;
            entry.hidden_basis_count = entry.hidden_basis_count.saturating_add(1);
            overall_partial = true;
            // Never fold hidden basis amounts into totals (prevents subtraction oracle).
            continue;
        }
        let Some(open_minor) = row
            .get("openAmount")
            .and_then(|v| parse_money_minor(v, ccy))
        else {
            entry.partial_coverage = true;
            overall_partial = true;
            continue;
        };
        let Some(next_total) = entry.total_open_minor.checked_add(open_minor) else {
            return problem_response(
                StatusCode::CONFLICT,
                "aifina.federated.balance_overflow",
                "currency balance overflow detected; reconciliation required",
                &perm_version,
                &return_target,
                false,
            );
        };
        entry.total_open_minor = next_total;
        if let Some(d) = econ_date {
            match &entry.latest_date {
                Some(prev) if prev.as_str() >= d => {}
                _ => entry.latest_date = Some(d.to_owned()),
            }
        }
        if include_basis {
            entry.items.push(json!({
                "openItemId": row.get("id").cloned().unwrap_or(Value::Null),
                "contractId": row.get("contractId").cloned().unwrap_or(Value::Null),
                "sourceDocumentId": row.get("sourceDocumentId").cloned().unwrap_or(Value::Null),
                "basisLabel": row.get("basisLabel").cloned().unwrap_or(Value::Null),
                "economicDate": econ_date,
                "currency": ccy,
                "openAmount": { "minor": open_minor.to_string(), "currency": ccy },
                "origAmount": row.get("origAmount").cloned().unwrap_or(Value::Null),
                "status": row.get("status").and_then(Value::as_str).unwrap_or("OPEN"),
            }));
        }
    }

    let currency_balances: Vec<Value> = groups
        .into_iter()
        .map(|(ccy, grp)| {
            json!({
                "currency": ccy,
                "totalOpen": { "minor": grp.total_open_minor.to_string(), "currency": ccy },
                "asOfDate": grp.latest_date.or_else(|| as_of_date.clone()),
                "sourceCapturedAtUtc": captured_at_utc,
                "stalenessSeconds": 0,
                "partialCoverage": grp.partial_coverage,
                "hiddenBasisCount": grp.hidden_basis_count,
                "items": grp.items,
            })
        })
        .collect();

    jcs_json_response(
        StatusCode::OK,
        &json!({
            "schema_version": SDUI_SCHEMA_VERSION,
            "placement_code": PLACEMENT_CODE,
            "readOnly": true,
            "sourceVersion": source_version,
            "capturedAtUtc": captured_at_utc,
            "permissionsVersion": perm_version,
            "returnTarget": return_target,
            "effectsCreated": 0,
            "data": {
                "orgId": ctx.org_id.as_str(),
                "counterpartyCompanyRef": req.counterparty_company_ref,
                "requestedAsOfDate": as_of_date,
                "sourceVersion": source_version,
                "capturedAtUtc": captured_at_utc,
                "partialCoverage": overall_partial,
                "hasNextPage": truncated,
                "currencyBalances": currency_balances,
            },
        }),
        &[],
    )
}

#[cfg(test)]
#[path = "counterparty_balance_tests.rs"]
mod tests;
