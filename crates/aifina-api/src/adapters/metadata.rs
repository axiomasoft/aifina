//! Metadata command and query transport on the hardened pipeline.
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
    wire::{ResponseMeta, SuccessEnvelope, jcs_json_response, jcs_problem_response},
};
use aifina_core::{ProblemDetails, scan_json_strict};
use aifina_ports::QueryRequest;
use axum::{
    Router,
    body::Body,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde::Deserialize;
use std::sync::Arc;

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/metadata/commands/{key}", post(command))
        .route("/api/v1/metadata/views/{key}", get(read))
}
pub(crate) fn command_ability(key: &str) -> Option<&'static str> {
    if let Some(a) = aifina_docs::adapters::legal_evidence::command_ability(key) {
        return Some(a);
    }
    aifina_store_pg::adapters::metadata::command_ability(
        key,
        aifina_store_pg::current_pg_sandbox_mode(),
    )
}
pub(crate) fn query_ability(key: &str) -> Option<&'static str> {
    if let Some(a) = aifina_config_enterprise::query_ability(key) {
        return Some(a);
    }
    if let Some(a) = aifina_docs::adapters::legal_evidence::query_ability(key) {
        return Some(a);
    }
    if let Some(a) = aifina_ledger::adapters::coa::query_ability(key)
        .or_else(|| aifina_ledger::adapters::settlement::query_ability(key))
        .or_else(|| aifina_ledger::adapters::month_close::query_ability(key))
        .or_else(|| aifina_store_pg::adapters::payroll::reads::query_ability(key))
        .or_else(|| aifina_store_pg::adapters::tax::query_ability(key))
        .or_else(|| aifina_store_pg::adapters::ru_vat::query_ability(key))
        .or_else(|| aifina_store_pg::adapters::ru_regimes::query_ability(key))
    {
        return Some(a);
    }
    if let Some(ability) = aifina_analytics::adapters::reports::copilot::ability(key) {
        return Some(ability);
    }
    if aifina_store_pg::adapters::reports::registered(key) {
        return Some("ledger.entry.read");
    }
    match key {
        aifina_store_sqlite::adapters::scenario::DIGEST
        | aifina_store_sqlite::adapters::scenario::MEMORY => Some("bank.statement.read"),
        aifina_store_pg::adapters::journal::analytics::VIEW
        | "fin.period_lock"
        | "fin.tax_period_lock"
        | "fin.tax_amended_delta"
        | "fin.vat_register"
        | "fin.lot_lineage"
        | "fin.trial_balance"
        | "fin.journal_entry"
        | "fin.profit_reconciliation_bridge"
        | "fin.analytic_month"
        | "fin.correspondence_month" => Some("ledger.entry.read"),
        "org.direction.tree" => Some("org.profile.read"),
        "doc.header" => Some("doc.primary.read"),
        "party.version.as_of" => Some("org.party.read"),
        "studio.schema.active" => Some("studio.package.read"),
        "studio.report" => Some("ledger.entry.read"),
        "studio.record" => Some("studio.package.edit_sandbox"),
        "info.as_of" | "accum.balance_as_of" => Some("doc.primary.read"),
        _ => None,
    }
}
async fn command(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(key): Path<String>,
) -> Response<Body> {
    if command_ability(&key).is_none() {
        return unknown();
    }
    use aifina_treasury::adapters::sql::treasury_requests as treasury;
    if matches!(
        key.as_str(),
        treasury::CREATE
            | treasury::APPROVE
            | treasury::MANAGE
            | treasury::CANCEL
            | treasury::SETTLE
            | treasury::BATCH
            | treasury::REPLACE
            | treasury::ESCALATION_REJECT
            | treasury::ESCALATION_REREVIEW
            | treasury::ESCALATION_CANCEL_REPLACE
    ) {
        return crate::routes::treasury::command(s, ctx, &key, StatusCode::CREATED).await;
    }
    if aifina_docs::adapters::legal_evidence::command_ability(&key).is_some() {
        return dispatch_idempotent_command(s, ctx, &key, StatusCode::CREATED, |_| {
            serde_json::json!({})
        })
        .await;
    }
    if key == crate::routes::tax_regcontent::COMMAND
        && let Err(problem) = crate::routes::tax_regcontent::ensure_apply_enabled(&s)
    {
        return crate::wire::jcs_problem_response(&problem);
    }
    if key == crate::routes::tax_returns::COMPILE_COMMAND
        && let Err(problem) =
            crate::routes::tax_returns::ensure_return_create_enabled(&s, &ctx.parsed_body)
    {
        return crate::wire::jcs_problem_response(&problem);
    }
    dispatch_idempotent_command(s, ctx, &key, StatusCode::CREATED, Clone::clone).await
}
#[derive(Deserialize)]
struct Filters {
    filters: String,
}
async fn read(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(key): Path<String>,
    Query(q): Query<Filters>,
) -> Response<Body> {
    if query_ability(&key).is_none() {
        return unknown();
    }
    if let Err(e) = scan_json_strict(q.filters.as_bytes()) {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            e.to_string(),
        ));
    }
    let filters = match serde_json::from_str(&q.filters) {
        Ok(v) => v,
        Err(e) => {
            return jcs_problem_response(&ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                e.to_string(),
            ));
        }
    };
    let is_seller_view = matches!(key.as_str(), "sellers.report.list" | "sellers.report.get");
    let now_start = crate::middleware::current_epoch_secs(&s);
    let mut query_ctx = ctx.tenant_ctx.clone();
    let (epoch_start, seller_can_stage, seller_can_post) = if is_seller_view {
        let Ok(snap) = s.authz.compile_snapshot_for_ctx(&ctx.tenant_ctx, now_start) else {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    "Assignment expired or revoked",
                )
                .with_status(403)
                .with_correlation_id(ctx.tenant_ctx.correlation_id.to_string()),
            );
        };
        if !crate::routes::admin_access::permits_live(
            &s,
            &ctx.tenant_ctx,
            "sellers.report.read",
            now_start,
        ) {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    "Missing sellers.report.read ability",
                )
                .with_status(403)
                .with_correlation_id(ctx.tenant_ctx.correlation_id.to_string()),
            );
        }
        query_ctx.policy_epoch = snap.rules_version;
        (
            Some(snap.rules_version),
            crate::routes::admin_access::permits_live(
                &s,
                &ctx.tenant_ctx,
                "sellers.report.ingest_stage",
                now_start,
            ),
            crate::routes::admin_access::permits_live(
                &s,
                &ctx.tenant_ctx,
                "sellers.report.post",
                now_start,
            ),
        )
    } else {
        (None, false, false)
    };
    match s
        .semantic_query
        .execute(
            &query_ctx,
            QueryRequest {
                limit: if aifina_analytics::adapters::reports::copilot::ability(&key).is_some() {
                    5000
                } else {
                    1
                },
                view_key: key,
                filters,
                cursor: None,
            },
        )
        .await
    {
        Ok(mut page) => {
            let mut headers: Vec<(&'static str, String)> = Vec::new();
            if let Some(ep) = epoch_start {
                let now_end = crate::middleware::current_epoch_secs(&s);
                let ok_end = s
                    .authz
                    .compile_snapshot_for_ctx(&ctx.tenant_ctx, now_end)
                    .is_ok_and(|snap| snap.rules_version == ep)
                    && crate::routes::admin_access::permits_live(
                        &s,
                        &ctx.tenant_ctx,
                        "sellers.report.read",
                        now_end,
                    );
                if !ok_end {
                    return jcs_problem_response(
                        &ProblemDetails::from_code(
                            "aifina.auth.permission_denied",
                            "Assignment changed or revoked during read",
                        )
                        .with_status(403)
                        .with_correlation_id(ctx.tenant_ctx.correlation_id.to_string()),
                    );
                }
                if let Some(obj) = page.data.as_object_mut() {
                    obj.insert(
                        "orgId".to_owned(),
                        serde_json::json!(ctx.tenant_ctx.org_id.as_str()),
                    );
                    obj.insert(
                        "permissionsVersion".to_owned(),
                        serde_json::json!(format!("p{ep}")),
                    );
                    obj.insert("canRead".to_owned(), serde_json::json!(true));
                    obj.insert(
                        "canIngestStage".to_owned(),
                        serde_json::json!(seller_can_stage),
                    );
                    obj.insert("canPost".to_owned(), serde_json::json!(seller_can_post));
                }
                headers.push(("cache-control", "private, no-store".to_owned()));
            }
            jcs_json_response(
                StatusCode::OK,
                &SuccessEnvelope {
                    data: page.data,
                    meta: ResponseMeta {
                        request_id: ctx.tenant_ctx.correlation_id.to_string(),
                        cmd_receipt_id: None,
                        idempotency_replayed: false,
                        policy_epoch: query_ctx.policy_epoch,
                        next_cursor: page.next_cursor,
                    },
                },
                &headers,
            )
        }
        Err(e) => jcs_problem_response(&e),
    }
}
fn unknown() -> Response<Body> {
    jcs_problem_response(
        &ProblemDetails::from_code(
            "aifina.metadata.unknown_operation",
            "Unknown metadata operation",
        )
        .with_status(404),
    )
}

#[cfg(test)]
mod tests {
    use super::{command_ability, query_ability};

    #[test]
    fn simplified_tax_metadata_uses_tax_capabilities() {
        assert_eq!(
            command_ability("tax.usn.record_lot_event"),
            Some("tax.calculation.run")
        );
        assert_eq!(query_ability("tax.usn.kudir"), Some("tax.register.read"));
        assert_eq!(
            command_ability("ru.regimes.ausn.settle"),
            Some("tax.calculation.run")
        );
        assert_eq!(
            query_ability("ru.regimes.ausn_settlement"),
            Some("tax.register.read")
        );
    }
}
