//! Metadata command and query transport on the hardened pipeline.
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
    wire::{ResponseMeta, SuccessEnvelope, jcs_json_response, jcs_problem_response},
};
use aifina_core::{ProblemDetails, scan_json_strict};
use aifina_ports::{CommandBus, QueryRequest, SemanticQuery};
use axum::{
    Router,
    body::Body,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Contract version of the metadata operation descriptor emitted by `describe_operation`.
pub(crate) const OPERATION_CONTRACT_VERSION: &str = "1.0.0";

/// Read-only contract card tying a metadata operation key to its schema, ability, and read path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OperationDescriptor {
    pub(crate) contract_version: &'static str,
    pub(crate) key: String,
    pub(crate) title: String,
    pub(crate) kind: &'static str,
    pub(crate) route: String,
    pub(crate) allowed_methods: Vec<&'static str>,
    pub(crate) ability: Option<&'static str>,
    pub(crate) config_slot: Option<&'static str>,
    pub(crate) install_profile: Option<&'static str>,
    pub(crate) sandbox_supported: bool,
    pub(crate) schema_ref: Option<&'static str>,
    pub(crate) ir_uid: Option<&'static str>,
    pub(crate) required_fields: Vec<&'static str>,
    pub(crate) read_method: Option<&'static str>,
    pub(crate) read_ability: Option<&'static str>,
    pub(crate) read_scope_note: Option<&'static str>,
    pub(crate) full_read_status: &'static str,
    pub(crate) receipt_type_status: &'static str,
    pub(crate) domain_event_status: &'static str,
    pub(crate) conflict_on_stale_revision: Option<&'static str>,
    pub(crate) read_only_when_disabled: Option<&'static str>,
    pub(crate) execution_confirmed: bool,
    pub(crate) callable: Option<bool>,
    pub(crate) config_state: &'static str,
    pub(crate) disabled_reason: Option<&'static str>,
}

/// Resolves a read-only operation descriptor from live route/ability registries.
///
/// `config_active`:
/// - `Some(true)` — configuration is known active for the target org.
/// - `Some(false)` — configuration is known disabled (read-only mode).
/// - `None` — runtime org state was not queried (e.g. static catalog inspection).
pub(crate) fn describe_operation(
    key: &str,
    config_active: Option<bool>,
) -> Option<OperationDescriptor> {
    if key == "ent.order.save" {
        let ability = command_ability(key);
        let read_ability = query_ability("ent.reference");
        let confirmed = ability.is_some() && read_ability.is_some();
        let (callable, config_state, disabled_reason) = if !confirmed {
            (
                Some(false),
                "unconfirmed",
                Some("Operation ability binding is missing; execution is denied."),
            )
        } else {
            match config_active {
                Some(true) => (Some(true), "active", None),
                Some(false) => (
                    Some(false),
                    "read_only",
                    Some(
                        "aifina.enterprise.read_only: conf:enterprise is disabled for org; ent.status stays readable (READ_ONLY); re-enable via ent.configure (human actor, plugin.org.enable).",
                    ),
                ),
                None => (
                    None,
                    "check_ent_status",
                    Some(
                        "Verify live org status via GET /api/v1/metadata/views/ent.status before calling.",
                    ),
                ),
            }
        };
        return Some(OperationDescriptor {
            contract_version: OPERATION_CONTRACT_VERSION,
            key: key.to_owned(),
            title: "Enterprise -> Sales Order -> Save".to_owned(),
            kind: "command",
            route: "/api/v1/metadata/commands/ent.order.save".to_owned(),
            allowed_methods: vec!["POST"],
            ability,
            config_slot: Some("conf:enterprise"),
            install_profile: Some("plugin_physical"),
            sandbox_supported: false,
            schema_ref: Some(
                "configs/enterprise/enterprise-config.v2.yaml#ir/documents/ent_sales_order",
            ),
            ir_uid: Some("019a0000-0000-7000-8000-000000000007"),
            required_fields: vec![
                "id (ord_)",
                "stageId (csg_)",
                "economicDate (YYYY-MM-DD, 1900..=2999)",
                "expectedRevision (i64, 0 for create)",
                "release (bool)",
                "lines[] (1..=1000: unique itemId sku_, quantity QtyScaled11 exact micro > 0)",
            ],
            read_method: Some(
                "GET /api/v1/metadata/views/ent.reference?filters={\"id\":\"ord_...\"}",
            ),
            read_ability,
            read_scope_note: Some(
                "ent.reference returns only {id, name, archived}; it is NOT sufficient to verify order lines or quantities.",
            ),
            full_read_status: "unknown",
            receipt_type_status: "confirmed",
            domain_event_status: "unknown",
            conflict_on_stale_revision: Some(
                "409 aifina.enterprise.revision: expectedRevision must equal current row_version (0 for create); economicDate cannot change on update; re-read version before retrying.",
            ),
            read_only_when_disabled: Some(
                "409 aifina.enterprise.read_only when conf:enterprise is disabled for org; ent.status returns READ_ONLY with doc.primary.read.",
            ),
            execution_confirmed: confirmed,
            callable,
            config_state,
            disabled_reason,
        });
    }

    if let Some(ability) = command_ability(key) {
        return Some(OperationDescriptor {
            contract_version: OPERATION_CONTRACT_VERSION,
            key: key.to_owned(),
            title: key.to_owned(),
            kind: "command",
            route: format!("/api/v1/metadata/commands/{key}"),
            allowed_methods: vec!["POST"],
            ability: Some(ability),
            config_slot: None,
            install_profile: None,
            sandbox_supported: false,
            schema_ref: None,
            ir_uid: None,
            required_fields: Vec::new(),
            read_method: None,
            read_ability: None,
            read_scope_note: None,
            full_read_status: "unknown",
            receipt_type_status: "unknown",
            domain_event_status: "unknown",
            conflict_on_stale_revision: None,
            read_only_when_disabled: None,
            execution_confirmed: false,
            callable: Some(false),
            config_state: "reference_only",
            disabled_reason: Some(
                "Operation is registered for ability routing, but its full execution contract card is not yet confirmed in catalog.",
            ),
        });
    }

    if let Some(ability) = query_ability(key) {
        return Some(OperationDescriptor {
            contract_version: OPERATION_CONTRACT_VERSION,
            key: key.to_owned(),
            title: key.to_owned(),
            kind: "view",
            route: format!("/api/v1/metadata/views/{key}"),
            allowed_methods: vec!["GET"],
            ability: Some(ability),
            config_slot: aifina_config_enterprise::query_ability(key).map(|_| "conf:enterprise"),
            install_profile: None,
            sandbox_supported: false,
            schema_ref: None,
            ir_uid: None,
            required_fields: Vec::new(),
            read_method: Some("GET /api/v1/metadata/views/{key}?filters={...}"),
            read_ability: Some(ability),
            read_scope_note: (key == "ent.reference").then_some(
                "ent.reference returns only {id, name, archived}; it is NOT sufficient to verify order lines or quantities.",
            ),
            full_read_status: "unknown",
            receipt_type_status: "not_applicable",
            domain_event_status: "not_applicable",
            conflict_on_stale_revision: None,
            read_only_when_disabled: None,
            execution_confirmed: false,
            callable: Some(false),
            config_state: "reference_only",
            disabled_reason: Some(
                "View is registered for ability routing, but its full response schema card is not yet confirmed in catalog.",
            ),
        });
    }

    None
}

/// Validates HTTP method and active-config eligibility for a cataloged operation.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn check_operation_invocation(
    key: &str,
    method: &str,
    config_active: bool,
) -> Result<OperationDescriptor, ProblemDetails> {
    let Some(desc) = describe_operation(key, Some(config_active)) else {
        return Err(ProblemDetails::from_code(
            "aifina.metadata.unknown_operation",
            format!("Unknown metadata operation `{key}`"),
        )
        .with_status(404));
    };
    if !desc.allowed_methods.contains(&method) {
        return Err(ProblemDetails::from_code(
            "aifina.metadata.method_not_allowed",
            format!(
                "Method `{method}` is not supported for `{key}`; allowed: {}",
                desc.allowed_methods.join(", ")
            ),
        )
        .with_status(405)
        .with_hint(format!(
            "Inspect GET /api/v1/metadata/operations/{key} for the allowed method and schema."
        )));
    }
    if !desc.execution_confirmed {
        return Err(ProblemDetails::from_code(
            "aifina.metadata.unconfirmed_operation",
            desc.disabled_reason
                .unwrap_or("Execution contract is not confirmed"),
        )
        .with_status(403)
        .with_hint("Read the operation card while execution remains disabled."));
    }
    if desc.callable == Some(false) {
        return Err(ProblemDetails::from_code(
            "aifina.enterprise.read_only",
            desc.disabled_reason
                .unwrap_or("Operation is read-only because configuration is disabled"),
        )
        .with_status(409));
    }
    Ok(desc)
}

async fn operation(Path(key): Path<String>) -> Response<Body> {
    match describe_operation(&key, None) {
        Some(desc) => jcs_json_response(StatusCode::OK, &desc, &[]),
        None => unknown(),
    }
}

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/metadata/commands/{key}", post(command))
        .route("/api/v1/metadata/views/{key}", get(read))
        .route("/api/v1/metadata/operations/{key}", get(operation))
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
    if s.sdk_runtime.host.command_bus().has_handler(&key) {
        let Some(claim) = ctx.idempotency_claim.clone() else {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.idempotency.key_missing",
                    "Missing Idempotency-Key header for SDK module command",
                )
                .with_status(400),
            );
        };
        let mut tx_guard = crate::router::ActiveTxCommitGuard::enter(
            Arc::clone(&s),
            ctx.tenant_ctx.org_id.as_str().to_owned(),
            &claim,
        );
        if let Err(prob) = s.idempotency.begin_commit_cas(
            ctx.tenant_ctx.org_id.as_str(),
            &claim.command_key,
            &claim.idempotency_key,
            &claim.lease_token,
        ) {
            return jcs_problem_response(&prob);
        }
        tx_guard.arm_ambiguous();
        let env = aifina_ports::CommandEnvelope {
            command_key: key,
            idempotency_key: claim.idempotency_key.clone(),
            payload: ctx.parsed_body.clone(),
        };
        return match s
            .sdk_runtime
            .host
            .command_bus()
            .dispatch(&ctx.tenant_ctx, env)
            .await
        {
            Ok(receipt) => {
                let status = StatusCode::from_u16(receipt.status_code).unwrap_or(StatusCode::OK);
                let body = SuccessEnvelope {
                    data: receipt.data,
                    meta: ResponseMeta {
                        request_id: ctx.tenant_ctx.correlation_id.to_string(),
                        cmd_receipt_id: Some(receipt.cmd_receipt_id.to_string()),
                        idempotency_replayed: receipt.idempotency_replayed,
                        policy_epoch: ctx.tenant_ctx.policy_epoch,
                        next_cursor: None,
                    },
                };
                let frozen_jcs = match aifina_core::canonicalize_jcs_string(&body) {
                    Ok(raw) => raw,
                    Err(e) => {
                        return jcs_problem_response(&ProblemDetails::from_code(
                            "aifina.sdk.invalid_receipt",
                            e.to_string(),
                        ));
                    }
                };
                if let Err(prob) = s.idempotency.commit_cas(
                    ctx.tenant_ctx.org_id.as_str(),
                    &claim.command_key,
                    &claim.idempotency_key,
                    &claim.lease_token,
                    crate::idempotency::StoredReceiptOutcome::UnaryJson {
                        status_code: status.as_u16(),
                        cached_response_jcs: frozen_jcs.clone(),
                    },
                ) {
                    return jcs_problem_response(&prob);
                }
                tx_guard.disarm();
                Response::builder()
                    .status(status)
                    .header(
                        axum::http::header::CONTENT_TYPE,
                        crate::wire::JSON_CONTENT_TYPE,
                    )
                    .header("X-Idempotency-Replayed", "false")
                    .body(Body::from(frozen_jcs.into_bytes()))
                    .unwrap_or_else(|_| jcs_json_response(status, &body, &[]))
            }
            Err(problem) => {
                if problem.status < 500
                    && let Ok(frozen_jcs) = aifina_core::canonicalize_jcs_string(&problem)
                    && s.idempotency
                        .commit_cas(
                            ctx.tenant_ctx.org_id.as_str(),
                            &claim.command_key,
                            &claim.idempotency_key,
                            &claim.lease_token,
                            crate::idempotency::StoredReceiptOutcome::UnaryJson {
                                status_code: problem.status,
                                cached_response_jcs: frozen_jcs,
                            },
                        )
                        .is_ok()
                {
                    tx_guard.disarm();
                }
                // On 5xx or serialization/CAS failure, tx_guard stays armed and marks
                // the Committing claim as Ambiguous on drop so retries cannot double-commit.
                jcs_problem_response(&problem)
            }
        };
    }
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
    if s.sdk_runtime.host.query_bus().has_handler(&key) {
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
        return match s
            .sdk_runtime
            .host
            .query_bus()
            .execute(
                &ctx.tenant_ctx,
                QueryRequest {
                    view_key: key,
                    filters,
                    cursor: None,
                    limit: aifina_core::DEFAULT_PAGE_LIMIT,
                },
            )
            .await
        {
            Ok(page) => {
                let body = SuccessEnvelope {
                    data: page.data,
                    meta: ResponseMeta {
                        request_id: ctx.tenant_ctx.correlation_id.to_string(),
                        cmd_receipt_id: None,
                        idempotency_replayed: false,
                        policy_epoch: ctx.tenant_ctx.policy_epoch,
                        next_cursor: page.next_cursor,
                    },
                };
                jcs_json_response(StatusCode::OK, &body, &[])
            }
            Err(problem) => jcs_problem_response(&problem),
        };
    }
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
    use super::{
        OPERATION_CONTRACT_VERSION, check_operation_invocation, command_ability,
        describe_operation, operation, query_ability,
    };
    use axum::{
        Router,
        body::Body,
        http::{Request, StatusCode},
        routing::get,
    };
    use serde_json::Value;
    use tower::ServiceExt;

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

    #[test]
    fn h16_ent_order_save_descriptor_read_only_and_method_checks() {
        let active = describe_operation("ent.order.save", Some(true)).expect("active descriptor");
        assert_eq!(active.contract_version, OPERATION_CONTRACT_VERSION);
        assert_eq!(active.ability, Some("doc.primary.draft"));
        assert_eq!(active.read_ability, Some("doc.primary.read"));
        assert_eq!(active.config_slot, Some("conf:enterprise"));
        assert_eq!(active.ir_uid, Some("019a0000-0000-7000-8000-000000000007"));
        assert_eq!(active.allowed_methods, vec!["POST"]);
        assert!(!active.sandbox_supported);
        assert_eq!(active.full_read_status, "unknown");
        assert_eq!(active.receipt_type_status, "confirmed");
        assert_eq!(active.domain_event_status, "unknown");
        assert!(active.execution_confirmed);
        assert_eq!(active.callable, Some(true));
        assert_eq!(active.config_state, "active");
        assert!(
            active
                .read_scope_note
                .is_some_and(|s| s.contains("NOT sufficient"))
        );
        assert!(
            active
                .conflict_on_stale_revision
                .is_some_and(|s| s.contains("aifina.enterprise.revision"))
        );
        assert!(check_operation_invocation("ent.order.save", "POST", true).is_ok());

        // Disabled configuration: descriptor remains readable, invocation returns 409 read_only.
        let disabled =
            describe_operation("ent.order.save", Some(false)).expect("disabled descriptor");
        assert_eq!(disabled.callable, Some(false));
        assert_eq!(disabled.config_state, "read_only");
        assert!(
            disabled.disabled_reason.is_some_and(
                |s| s.contains("aifina.enterprise.read_only") && s.contains("ent.status")
            )
        );
        let ro_err = check_operation_invocation("ent.order.save", "POST", false)
            .expect_err("disabled command must fail");
        assert_eq!(ro_err.status, 409);
        assert_eq!(ro_err.code, "aifina.enterprise.read_only");

        // Unsupported HTTP method -> 405.
        let method_err = check_operation_invocation("ent.order.save", "GET", true)
            .expect_err("GET on command must fail");
        assert_eq!(method_err.status, 405);
        assert_eq!(method_err.code, "aifina.metadata.method_not_allowed");
        assert!(method_err.detail.contains("POST"));

        let view_method_err = check_operation_invocation("ent.reference", "POST", true)
            .expect_err("POST on view must fail");
        assert_eq!(view_method_err.status, 405);
        assert!(view_method_err.detail.contains("GET"));

        // Registered but unconfirmed operation: help readable, invocation denied (403).
        let unconfirmed =
            describe_operation("tax.usn.record_lot_event", Some(true)).expect("reference card");
        assert!(!unconfirmed.execution_confirmed);
        assert_eq!(unconfirmed.callable, Some(false));
        assert_eq!(unconfirmed.config_state, "reference_only");
        let unconf_err = check_operation_invocation("tax.usn.record_lot_event", "POST", true)
            .expect_err("unconfirmed command must be denied");
        assert_eq!(unconf_err.status, 403);
        assert_eq!(unconf_err.code, "aifina.metadata.unconfirmed_operation");

        // Unknown operation -> None / 404.
        assert!(describe_operation("ent.does_not_exist", None).is_none());
        let unknown_err = check_operation_invocation("ent.does_not_exist", "POST", true)
            .expect_err("unknown op must return 404");
        assert_eq!(unknown_err.status, 404);
        assert_eq!(unknown_err.code, "aifina.metadata.unknown_operation");
    }

    #[tokio::test]
    async fn h16_operation_catalog_route_serves_jcs_card_and_404() {
        let app = Router::new().route("/api/v1/metadata/operations/{key}", get(operation));
        let ok_res = app
            .clone()
            .oneshot(
                Request::get("/api/v1/metadata/operations/ent.order.save")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(ok_res.status(), StatusCode::OK);
        let ok_bytes = axum::body::to_bytes(ok_res.into_body(), 16_384)
            .await
            .expect("bytes");
        let card: Value = serde_json::from_slice(&ok_bytes).expect("json");
        assert_eq!(card["contractVersion"], OPERATION_CONTRACT_VERSION);
        assert_eq!(card["key"], "ent.order.save");
        assert_eq!(card["ability"], "doc.primary.draft");
        assert_eq!(card["readAbility"], "doc.primary.read");
        assert_eq!(card["configState"], "check_ent_status");
        assert!(card["callable"].is_null());
        assert_eq!(card["fullReadStatus"], "unknown");
        assert_eq!(card["domainEventStatus"], "unknown");

        let miss_res = app
            .oneshot(
                Request::get("/api/v1/metadata/operations/ent.does_not_exist")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(miss_res.status(), StatusCode::NOT_FOUND);
        let miss_bytes = axum::body::to_bytes(miss_res.into_body(), 4_096)
            .await
            .expect("bytes");
        let problem: Value = serde_json::from_slice(&miss_bytes).expect("json");
        assert_eq!(problem["code"], "aifina.metadata.unknown_operation");
    }
}
