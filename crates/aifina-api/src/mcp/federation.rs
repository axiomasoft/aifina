//! Sibling facades over the session's verified CQRS bindings.
use super::{McpServices, budget_problem, pagination::JcsBudget};
use crate::routes::sibling_saga;
use aifina_bridges::sibling::{
    deal::invalid,
    saga::{ClosingRequest, Step},
};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_docs::adapters::legal_evidence::SUMMARY;
use aifina_ports::{CommandEnvelope, QueryRequest, SemanticQuery, scenario::Direction};
use aifina_store_sqlite::adapters::scenario::sibling as saga;
use serde_json::{Value, json};

pub(super) fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.permission_denied",
        "tool outside the admitted MCP scope",
    )
    .with_status(403)
    .with_hint("Choose a tool returned by tools/list for the current employee.")
}
pub(super) fn overrides_scope(value: &Value) -> bool {
    match value {
        Value::Array(a) => a.iter().any(overrides_scope),
        Value::Object(o) => o.iter().any(|(k, v)| {
            matches!(k.as_str(), "caller_surface" | "callerSurface" | "trusted")
                || overrides_scope(v)
        }),
        _ => false,
    }
}
pub(super) async fn call(
    s: &McpServices<'_>,
    ctx: &TenantCtx,
    id: u8,
    args: Value,
    key: Option<&str>,
    now: i64,
) -> Result<Value, ProblemDetails> {
    let view = match id {
        1 => saga::SETTLEMENT,
        2 => saga::ACTS,
        3 => SUMMARY,
        6 => {
            let run = crate::idempotency::validate_idempotency_key(key)?;
            let step = Step {
                run_id: run.into(),
                scenario_id: "sibling_closing_request".into(),
                step_id: "closing_request".into(),
                steps: vec!["closing_request".into()],
                payload: serde_json::from_value::<ClosingRequest>(args).map_err(invalid)?,
            };
            let cmd = CommandEnvelope {
                command_key: saga::STEP.into(),
                idempotency_key: step.key(Direction::Execute)?,
                payload: json!(step),
            };
            return sibling_saga::write(s.command_bus, ctx, cmd, now)
                .await
                .map(|r| r.data);
        }
        _ => return Err(denied()),
    };
    let q = QueryRequest {
        view_key: view.into(),
        filters: args,
        limit: 50,
        cursor: None,
    };
    let page = if let Some(host) = sibling_saga::local() {
        saga::LocalSaga(&host, now.saturating_mul(1000))
            .execute(ctx, q)
            .await?
    } else {
        s.semantic_query.execute(ctx, q).await?
    };
    Ok(page.data)
}
pub(super) fn scrub(
    s: &McpServices<'_>,
    ctx: &TenantCtx,
    data: &Value,
) -> Result<Value, ProblemDetails> {
    let value = s
        .authz
        .with_lock(|st| st.scrub_json_for_session(&ctx.org_id, &ctx.session_id, data))?;
    let text = String::from_utf8(JcsBudget::Result.encode(&value).map_err(budget_problem)?)
        .map_err(invalid)?;
    Ok(json!({
        "structuredContent": value,
        "content": [{"type":"text","text":text}],
        "isError": false
    }))
}
