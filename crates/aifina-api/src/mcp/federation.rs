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
use aifina_store_sqlite::adapters::{agent_events, scenario::sibling as saga};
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
    let deal = args["dealUuid"].clone();
    let q = QueryRequest {
        view_key: view.into(),
        filters: args,
        limit: 50,
        cursor: None,
    };
    let local = sibling_saga::local();
    let mut page = if let Some(host) = &local {
        saga::LocalSaga(host, now.saturating_mul(1000))
            .execute(ctx, q)
            .await?
    } else {
        s.semantic_query.execute(ctx, q).await?
    };
    if id == 1 {
        // LocalSaga has already checked deal ownership. An empty register
        // carries no money from which to infer the organization's currency.
        if page.data.get("currency").is_none()
            && page.data.get("schema_version").is_none()
            && page.data["invoices"].as_array().is_some_and(Vec::is_empty)
        {
            let org = if let Some(host) = local {
                host.with_tenant_reader(ctx, invalid, |db, ctx| {
                    agent_events::lookup(db, ctx, saga::SETTLEMENT)
                })
                .await?
            } else {
                agent_events::project(s.semantic_query, ctx, saga::SETTLEMENT).await?
            };
            page.data["currency"] = org.data["currency"].clone();
        }
        return settlement(ctx.org_id.as_str(), &deal, page.data, now);
    }
    Ok(page.data)
}

// LocalSaga exposes paid and remaining money per invoice. Never turn a
// missing deal, mixed currencies or incomplete amounts into a zero balance.
fn settlement(org: &str, deal: &Value, data: Value, now: i64) -> Result<Value, ProblemDetails> {
    if data.get("orgId").is_some_and(|id| id != org)
        || data.get("dealUuid").is_some_and(|id| id != deal)
    {
        return Err(denied());
    }
    if let Some(version) = data.get("schema_version") {
        if version != "aifina.federation.f01_settlement_status.v1"
            || data["orgId"] != org
            || &data["dealUuid"] != deal
        {
            return Err(denied());
        }
        return Ok(data);
    }
    let rows = data["invoices"].as_array().ok_or_else(denied)?;
    let currency = match rows.first() {
        Some(row) => row["paid"]["currency"].as_str(),
        None => data["currency"].as_str(),
    }
    .filter(|code| code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase()))
    .ok_or_else(denied)?;
    let amount = |money: &Value| {
        if money["currency"] != currency {
            return Err(denied());
        }
        money["minor"]
            .as_str()
            .ok_or_else(denied)?
            .parse::<i64>()
            .map_err(invalid)
    };
    let add = |a: i64, b: i64| {
        a.checked_add(b)
            .filter(|value| value.unsigned_abs() < 1_000_000_000_000_000_000)
            .ok_or_else(|| invalid("settlement overflow"))
    };
    let mut paid = 0;
    let mut outstanding = 0;
    let mut invoices = Vec::new();
    for row in rows {
        let payment = amount(&row["paid"])?;
        let balance = amount(&row["balance"])?;
        paid = add(paid, payment)?;
        outstanding = add(outstanding, balance)?;
        invoices.push(json!({
            "docId": row["invoiceId"],
            "status": if balance <= 0 { "paid" } else if payment > 0 { "partially_paid" } else { "issued" },
            "totalMinor": add(payment, balance)?.to_string(),
            "paidMinor": payment.to_string()
        }));
    }
    let state = match outstanding.cmp(&0) {
        std::cmp::Ordering::Equal if rows.is_empty() => "unbilled",
        std::cmp::Ordering::Less => "overpaid",
        std::cmp::Ordering::Equal => "paid",
        std::cmp::Ordering::Greater if paid > 0 => "partially_paid",
        std::cmp::Ordering::Greater => "open",
    };
    let locked = match data.get("advanceLockApplied") {
        Some(flag) => flag.as_bool().ok_or_else(denied)?,
        None => false,
    };
    let mut result = json!({
        "schema_version": "aifina.federation.f01_settlement_status.v1",
        "dealUuid": deal, "orgId": org, "currency": currency,
        "settlementState": state, "invoicedMinor": add(paid, outstanding)?.to_string(),
        "paidMinor": paid.to_string(), "outstandingMinor": outstanding.to_string(),
        "advanceLockApplied": locked,
        "asOfUtc": jiff::Timestamp::from_second(now).map_err(invalid)?.to_string()
    });
    if let Some(rate) = data.get("advanceLockRate") {
        result["advanceLockRate"] = rate.clone();
    }
    // A saga invoice identifier need not be a primary document identifier.
    if invoices.len() <= 100
        && invoices
            .iter()
            .all(|i| i["docId"].as_str().is_some_and(|id| id.starts_with("doc_")))
    {
        result["invoices"] = Value::Array(invoices);
    }
    Ok(result)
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

#[test]
fn settlement_projects_local_invoice_and_rejects_mismatched_scope()
-> Result<(), Box<dyn std::error::Error>> {
    let org = "org_01JFX000000000000000000001";
    let deal = json!("01945000-0000-7000-8000-000000000007");
    let mut data = json!({"invoices":[{
        "invoiceId":"doc_01JFX000000000000000000099",
        "paid":{"minor":"9000000","currency":"RUB"},
        "balance":{"minor":"6000000","currency":"RUB"}
    }],"paymentEvents":[]});
    let result = settlement(org, &deal, data.clone(), 0)?;
    let schema = serde_json::from_str(include_str!(
        "../../../../contracts/schemas/f01-deal-settlement.v1.schema.json"
    ))?;
    assert!(jsonschema::validator_for(&schema)?.is_valid(&result));
    assert_eq!(result["invoicedMinor"], "15000000");
    assert_eq!(result["paidMinor"], "9000000");
    assert_eq!(result["outstandingMinor"], "6000000");
    assert_eq!(result["settlementState"], "partially_paid");
    assert_eq!(result["invoices"][0]["totalMinor"], "15000000");
    assert!(settlement("org_01JFX000000000000000000002", &deal, result, 0).is_err());
    data["invoices"][0]["paid"]["currency"] = json!("USD");
    assert!(settlement(org, &deal, data, 0).is_err());
    assert!(settlement(org, &deal, json!({"invoices":[]}), 0).is_err());
    assert!(settlement(org, &deal, json!({"currency":"EUR"}), 0).is_err());
    let empty = settlement(org, &deal, json!({"invoices":[],"currency":"EUR"}), 0)?;
    assert_eq!(empty["settlementState"], "unbilled");
    assert_eq!(empty["currency"], "EUR");
    Ok(())
}
