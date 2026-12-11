//! HTTP routes for holding VGO elimination (`conf:holding_vgo`) and consolidated reports.

use std::sync::Arc;

use aifina_core::{CurrencyCode, Money, ProblemDetails, WireMoney};
use aifina_ledger::domain::coa::BookScope;
use aifina_licensing::op_registry::{OperationLicenseClass, classify_http_operation};
use aifina_org::tenancy_hierarchy::OrgKind;
use aifina_ports::QueryRequest;
use aifina_store_sqlite::adapters::holding::{ERR_RSBU_WRITE_FORBIDDEN, ERR_UNRESOLVED_ICMR_DIFF};
use axum::{
    Router,
    extract::{Extension, State},
    http::StatusCode,
    response::Response,
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
    wire::{jcs_json_response, jcs_problem_response},
};

pub(crate) const ELIMINATE_PATH: &str = "/api/v1/ledger/holding/eliminate";
pub(crate) const CONSOLIDATED_PATH: &str = "/api/v1/reports/holding/consolidated";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EliminateRequest {
    org_kind: String,
    book_code: String,
    posting_period: String,
    vgo_class: String,
    #[serde(default)]
    icmr_statuses: Vec<String>,
    /// Accepted so older clients still deserialize. Never copied into the receipt.
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "kept so an old eliminate body still parses; the amount is not returned"
    )]
    total_eliminated: Option<WireMoney>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConsolidatedReportRequest {
    posting_period: String,
    #[serde(default = "default_grouping")]
    grouping: String,
    /// Accepted so older clients still deserialize. Never copied into the report.
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "kept so an old consolidated body still parses; books supply the totals"
    )]
    mgmt_total: Option<WireMoney>,
    /// Accepted so older clients still deserialize. Never copied into the report.
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "kept so an old consolidated body still parses; books supply the totals"
    )]
    elim_total: Option<WireMoney>,
}

fn default_grouping() -> String {
    "ROLLUP".to_owned()
}
fn bad_req(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.holding.invalid_request", e.to_string()).with_status(422)
}

const MGMT_MINOR_KEYS: &[&str] = &["mgmtNetMinor", "mgmt_net_minor"];
const ELIM_MINOR_KEYS: &[&str] = &["elimNetMinor", "elim_net_minor"];

/// Sums book rows on a `holding.consolidated` page.
///
/// A row counts when it carries both `mgmtNetMinor`/`mgmt_net_minor` and
/// `elimNetMinor`/`elim_net_minor` (canonical decimal string or `i64`, never a float).
/// `consolidated` is the checked sum of those minors. With no such rows the totals are
/// zero in the page currency, or `RUB` when the page itself names no currency.
/// Caller-supplied amounts are not an input.
fn totals_from_consolidated_page(page: &Value) -> Result<(Money, Money, Money), ProblemDetails> {
    let mut currency = currency_of(page)?;
    let mut mgmt: i128 = 0;
    let mut elim: i128 = 0;
    for row in balance_rows(page)? {
        let (mgmt_minor, mgmt_ccy) = row_minor(row, MGMT_MINOR_KEYS)?;
        let (elim_minor, elim_ccy) = row_minor(row, ELIM_MINOR_KEYS)?;
        agree(&mut currency, currency_of(row)?)?;
        agree(&mut currency, mgmt_ccy)?;
        agree(&mut currency, elim_ccy)?;
        mgmt = mgmt
            .checked_add(i128::from(mgmt_minor))
            .ok_or_else(|| bad_req("mgmt total overflow"))?;
        elim = elim
            .checked_add(i128::from(elim_minor))
            .ok_or_else(|| bad_req("elim total overflow"))?;
    }
    let currency = currency.unwrap_or(CurrencyCode::RUB);
    let mgmt = money(mgmt, currency)?;
    let elim = money(elim, currency)?;
    Ok((mgmt, elim, mgmt.checked_add(elim).map_err(bad_req)?))
}

fn balance_rows(page: &Value) -> Result<Vec<&Value>, ProblemDetails> {
    let Some(list) = page.as_array().or_else(|| {
        page.get("rows")
            .or_else(|| page.get("balances"))
            .and_then(Value::as_array)
    }) else {
        return match minor_sides(page) {
            (false, false) => Ok(Vec::new()),
            (true, true) => Ok(vec![page]),
            _ => Err(bad_req("consolidated row missing mgmt or elim minor")),
        };
    };
    let mut rows = Vec::new();
    for row in list {
        match minor_sides(row) {
            (false, false) => {}
            (true, true) => rows.push(row),
            _ => return Err(bad_req("consolidated row missing mgmt or elim minor")),
        }
    }
    Ok(rows)
}

fn minor_sides(v: &Value) -> (bool, bool) {
    let Some(obj) = v.as_object() else {
        return (false, false);
    };
    (
        MGMT_MINOR_KEYS.iter().any(|key| obj.contains_key(*key)),
        ELIM_MINOR_KEYS.iter().any(|key| obj.contains_key(*key)),
    )
}

fn row_minor(row: &Value, keys: &[&str]) -> Result<(i64, Option<CurrencyCode>), ProblemDetails> {
    let obj = row
        .as_object()
        .ok_or_else(|| bad_req("balance row must be an object"))?;
    let value = keys
        .iter()
        .find_map(|key| obj.get(*key))
        .ok_or_else(|| bad_req("missing minor"))?;
    parse_minor(value)
}

fn parse_minor(v: &Value) -> Result<(i64, Option<CurrencyCode>), ProblemDetails> {
    let (raw, currency) = if let Some(minor) = v.get("minor") {
        if minor.get("minor").is_some() {
            return Err(bad_req("nested minor"));
        }
        (minor, currency_of(v)?)
    } else {
        (v, None)
    };
    if let Some(amount) = raw.as_i64() {
        return Ok((amount, currency));
    }
    if raw.is_number() {
        return Err(bad_req("minor must be an i64, not a float"));
    }
    let Some(text) = raw.as_str() else {
        return Err(bad_req("minor must be a decimal string or i64"));
    };
    if !canonical_i64(text) {
        return Err(bad_req(format!("non-canonical minor `{text}`")));
    }
    Ok((text.parse::<i64>().map_err(bad_req)?, currency))
}

fn canonical_i64(text: &str) -> bool {
    let (neg, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    if digits == "0" {
        return !neg;
    }
    !digits.starts_with('0')
}

fn currency_of(v: &Value) -> Result<Option<CurrencyCode>, ProblemDetails> {
    let Some(raw) = v
        .get("currency")
        .or_else(|| v.get("functionalCurrency"))
        .or_else(|| v.get("functional_currency"))
    else {
        return Ok(None);
    };
    let Some(text) = raw.as_str() else {
        return Err(bad_req("currency must be a string"));
    };
    CurrencyCode::parse(text).map(Some).map_err(bad_req)
}

fn agree(
    slot: &mut Option<CurrencyCode>,
    next: Option<CurrencyCode>,
) -> Result<(), ProblemDetails> {
    match (*slot, next) {
        (_, None) => Ok(()),
        (None, Some(code)) => {
            *slot = Some(code);
            Ok(())
        }
        (Some(left), Some(right)) if left == right => Ok(()),
        (Some(left), Some(right)) => {
            Err(bad_req(format!("currency mismatch `{left}` != `{right}`")))
        }
    }
}

fn money(minor: i128, currency: CurrencyCode) -> Result<Money, ProblemDetails> {
    Money::new(i64::try_from(minor).map_err(bad_req)?, currency).map_err(bad_req)
}

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(ELIMINATE_PATH, post(eliminate))
        .route(CONSOLIDATED_PATH, post(consolidated))
}

async fn eliminate(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response {
    let slot = match classify_http_operation("POST", ELIMINATE_PATH) {
        OperationLicenseClass::StatutoryCompletion { slot_hint: Some(s) } => s,
        _ => "conf:holding_vgo",
    };
    let req: EliminateRequest = match serde_json::from_value(pctx.parsed_body.clone()) {
        Ok(r) => r,
        Err(e) => return jcs_problem_response(&bad_req(e)),
    };
    let EliminateRequest {
        org_kind,
        book_code,
        posting_period,
        vgo_class,
        icmr_statuses,
        total_eliminated: _,
    } = req;
    if book_code != BookScope::MgmtElim.as_str()
        || org_kind != OrgKind::VirtualElimination.as_sql_str()
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                ERR_RSBU_WRITE_FORBIDDEN,
                format!("forbidden target `{org_kind}/{book_code}`"),
            )
            .with_status(403),
        );
    }
    if icmr_statuses.iter().any(|s| s == "UNRESOLVED_DIFF") {
        return jcs_problem_response(
            &ProblemDetails::from_code(ERR_UNRESOLVED_ICMR_DIFF, "blocked by UNRESOLVED_DIFF")
                .with_status(409),
        );
    }
    dispatch_idempotent_command(state, pctx, "ledger.holding.consolidate", StatusCode::OK, move |_| {
        json!({"slot": slot, "bookCode": "MGMT_ELIM", "postingPeriod": posting_period, "vgoClass": vgo_class})
    }).await
}

async fn consolidated(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response {
    let res = async {
        let req: ConsolidatedReportRequest = serde_json::from_value(pctx.parsed_body.clone()).map_err(bad_req)?;
        let ConsolidatedReportRequest { posting_period, grouping, mgmt_total: _, elim_total: _ } = req;
        let page = state.semantic_query.execute(&pctx.tenant_ctx, QueryRequest {
            view_key: "holding.consolidated".into(),
            filters: json!({"postingPeriod": posting_period, "grouping": grouping}),
            cursor: None,
            limit: 100,
        }).await?;
        let (mgmt, elim, consol) = totals_from_consolidated_page(&page.data)?;
        Ok::<_, ProblemDetails>(json!({"viewKey": "holding.consolidated", "postingPeriod": posting_period, "grouping": grouping, "mgmtTotal": WireMoney::from(mgmt), "elimTotal": WireMoney::from(elim), "consolidatedTotal": WireMoney::from(consol), "source": page.data}))
    }.await;
    match res {
        Ok(body) => jcs_json_response(StatusCode::OK, &body, &[]),
        Err(prob) => jcs_problem_response(&prob),
    }
}

#[cfg(test)]
mod tests {
    use super::{CONSOLIDATED_PATH, ELIMINATE_PATH};
    use crate::{ApiConfig, ApiState, BearerSession, build_router};
    use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
    use aifina_core::{
        ActorId, ActorKind, CurrencyCode, Money, OrgId, SessionId, TenantId, WireMoney,
        jcs_sha256_hex,
    };
    use aifina_ports::UiSchemaDocument;
    use aifina_studio::{adapters::yaml_loader, domain::catalog_guard::CatalogGuard};
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use serde_json::{Value, json};
    use std::{path::Path, sync::Arc};
    use tokio_util::sync::CancellationToken;
    use tower::ServiceExt;

    #[tokio::test]
    async fn holding_routes_slot_guard_and_studio_forms() -> Result<(), Box<dyn std::error::Error>>
    {
        let state = Arc::new(ApiState::new(
            ApiConfig::default(),
            CancellationToken::new(),
        ));
        let org_id = OrgId::from_parts(1, 0, 9);
        let actor_id = ActorId::from_parts(1, 0, 2);
        let persona = PersonaId::ChiefAccountant;
        state.authz.grant_role(
            UserRoleAssignment {
                id: "holding-fixture".into(),
                org_id: org_id.clone(),
                user_id: actor_id.to_string(),
                role_id: persona.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "holding consolidation route test".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
        state.register_bearer_session(
            "tok-holding",
            BearerSession {
                tenant_id: TenantId::from_parts(1, 0, 1),
                org_id,
                actor_id,
                actor_kind: ActorKind::Human,
                session_id: SessionId::from_parts(1, 0, 3),
                active_role_id: persona.as_str().into(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".into(),
                read_sensitive: true,
            },
        );
        let app = build_router(state);
        let call = |path: &'static str, key: Option<&'static str>, body: Value| {
            let app = app.clone();
            async move {
                let mut b = Request::builder()
                    .method("POST")
                    .uri(path)
                    .header("Authorization", "Bearer tok-holding")
                    .header("Content-Type", "application/json");
                if let Some(k) = key {
                    b = b.header("Idempotency-Key", k);
                }
                let resp = app.oneshot(b.body(Body::from(body.to_string()))?).await?;
                Ok::<_, Box<dyn std::error::Error>>((
                    resp.status().as_u16(),
                    serde_json::from_slice::<Value>(&to_bytes(resp.into_body(), 65536).await?)?,
                ))
            }
        };
        let ok_req = json!({"orgKind":"VIRTUAL_ELIMINATION","bookCode":"MGMT_ELIM","postingPeriod":"2026-03","vgoClass":"TURNOVER_AND_TAX","icmrStatuses":["MATCHED_EXACT"],"totalEliminated":{"minor":"10000000","currency":"RUB"}});
        assert_eq!(call(ELIMINATE_PATH, None, ok_req.clone()).await?.0, 400);
        let (st_r, p_r) = call(ELIMINATE_PATH, Some("holding-elim-rsbu-01"), json!({"orgKind":"LEGAL_ENTITY","bookCode":"RSBU","postingPeriod":"2026-03","vgoClass":"TURNOVER_AND_TAX","icmrStatuses":[],"totalEliminated":{"minor":"100","currency":"RUB"}})).await?;
        assert_eq!(
            (st_r, p_r["code"].as_str()),
            (403, Some("aifina.holding.rsbu_write_forbidden"))
        );
        let (st_d, p_d) = call(ELIMINATE_PATH, Some("holding-elim-diff-01"), json!({"orgKind":"VIRTUAL_ELIMINATION","bookCode":"MGMT_ELIM","postingPeriod":"2026-03","vgoClass":"TURNOVER_AND_TAX","icmrStatuses":["UNRESOLVED_DIFF"],"totalEliminated":{"minor":"100","currency":"RUB"}})).await?;
        assert_eq!(
            (st_d, p_d["code"].as_str()),
            (409, Some("aifina.holding.unresolved_icmr_diff"))
        );
        let (st_o, o_b) = call(ELIMINATE_PATH, Some("holding-elim-ok-0001"), ok_req).await?;
        assert_eq!(
            (st_o, o_b["data"]["slot"].as_str()),
            (200, Some("conf:holding_vgo"))
        );
        assert_eq!(
            (
                o_b["data"]["bookCode"].as_str(),
                o_b["data"]["postingPeriod"].as_str(),
                o_b["data"]["vgoClass"].as_str(),
                o_b["data"].get("totalEliminated")
            ),
            (
                Some("MGMT_ELIM"),
                Some("2026-03"),
                Some("TURNOVER_AND_TAX"),
                None
            )
        );
        assert!(!serde_json::to_string(&o_b)?.contains("\"10000000\""));
        let (st_c, c_b) = call(CONSOLIDATED_PATH, Some("holding-consol-00001"), json!({"postingPeriod":"2026-03","grouping":"ROLLUP","mgmtTotal":{"minor":"6100000","currency":"RUB"},"elimTotal":{"minor":"-3100000","currency":"RUB"}})).await?;
        let (mgmt, elim, consol) = super::totals_from_consolidated_page(&c_b["source"])?;
        assert_eq!(st_c, 200);
        assert_ne!(c_b["consolidatedTotal"]["minor"].as_str(), Some("3000000"));
        assert_eq!(
            c_b["mgmtTotal"],
            serde_json::to_value(WireMoney::from(mgmt))?
        );
        assert_eq!(
            c_b["elimTotal"],
            serde_json::to_value(WireMoney::from(elim))?
        );
        assert_eq!(
            c_b["consolidatedTotal"],
            serde_json::to_value(WireMoney::from(consol))?
        );
        let yaml = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../configs/holding/studio/holding_forms.aifina.yaml"),
        )?;
        assert!(yaml.lines().count() <= 160);
        let doc: Value = serde_json::from_slice(&yaml_loader::load(&yaml)?.jcs)?;
        CatalogGuard::from_schema()
            .map_err(|e| format!("{e:?}"))?
            .validate_renderer_document(&UiSchemaDocument {
                form_key: "holding.consolidation_workbench".into(),
                version: 1,
                schema_sha256: jcs_sha256_hex(&doc)?,
                schema_json: doc,
            })?;
        Ok(())
    }

    #[test]
    fn holding_routes_totals_from_consolidated_page() -> Result<(), Box<dyn std::error::Error>> {
        let page = json!({
            "currency": "RUB",
            "rows": [
                {"accountCode": "90.01", "mgmtNetMinor": "6100000", "elimNetMinor": "0"},
                {"account_code": "60.01", "mgmt_net_minor": 0, "elim_net_minor": "-3100000"}
            ]
        });
        let (mgmt, elim, consol) = super::totals_from_consolidated_page(&page)?;
        let rub = |minor| Money::new(minor, CurrencyCode::RUB);
        assert_eq!(
            (mgmt, elim, consol),
            (rub(6_100_000)?, rub(-3_100_000)?, rub(3_000_000)?)
        );
        let empty = json!({"viewKey": "holding.consolidated", "orgId": "org_01"});
        let (mgmt, elim, consol) = super::totals_from_consolidated_page(&empty)?;
        assert_eq!((mgmt, elim, consol), (rub(0)?, rub(0)?, rub(0)?));
        Ok(())
    }
}
