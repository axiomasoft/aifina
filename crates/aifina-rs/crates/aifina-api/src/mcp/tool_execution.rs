//! Authorized report execution, durable replay and org-scoped export resources.
use super::{
    McpServices,
    claim_check::{ClaimCheck, ClaimCheckUri},
    pagination::{JcsBudget, PageError},
};
use aifina_core::{
    BusinessDate, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ports::{CustodyBlobRef, QueryRequest};
use aifina_store_sqlite::adapters::agent_events::{Evidence, project};
use serde_json::{Value, json};

pub(super) const CHECKS: &str = "aifina_skd_close_run_month_checks_36";
pub(super) const WHATIF: &str = "aifina_skd_close_simulate_what_if";
pub(super) const PREVIEW: &str = "aifina_skd_close_preview_month_close_osv";
pub(super) const EXPORT: &str = "aifina_skd_close_export_osv_xlsx";
const RESOURCE: &str = "mcp://aifina/exports/";
const XLSX: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
}
fn forbidden() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.permission_denied",
        "ERR_VAULT_CROSS_TENANT_FORBIDDEN",
    )
    .with_status(403)
}
async fn verify(host: &McpServices<'_>, ctx: &TenantCtx, uri: &str) -> Result<(), ProblemDetails> {
    let uri = uri.parse::<ClaimCheckUri>().map_err(invalid)?;
    let blob = CustodyBlobRef::from(uri.clone());
    let verdict = host
        .custody
        .verify_custody_integrity(&ctx.org_id, &blob)
        .await
        .map_err(|e| {
            if matches!(e.status, 400 | 403 | 404) {
                forbidden()
            } else {
                e
            }
        })?;
    if verdict.intact
        && verdict.blob_ref == blob
        && verdict.actual_sha256_hex == uri.sha256_hex()
        && verdict.expected_sha256_hex == uri.sha256_hex()
    {
        Ok(())
    } else {
        Err(forbidden())
    }
}

pub(super) async fn verify_claims(
    host: &McpServices<'_>,
    ctx: &TenantCtx,
    args: &Value,
) -> Result<(), ProblemDetails> {
    for field in ["blob_ref", "vaulter_blob_ref"] {
        if let Some(uri) = args[field].as_str() {
            verify(host, ctx, uri).await?;
        }
    }
    Ok(())
}

fn scope(ctx: &TenantCtx) -> Result<String, ProblemDetails> {
    jcs_sha256_hex(&(
        &ctx.tenant_id,
        &ctx.org_id,
        &ctx.session_id,
        &ctx.actor_id,
        ctx.actor_kind,
        &ctx.active_role_id,
        ctx.policy_epoch,
        ctx.staff_epoch,
        &ctx.visible_direction_ids,
        ctx.read_sensitive,
        aifina_store_pg::current_pg_sandbox_mode(),
    ))
    .map_err(invalid)
}

pub(super) async fn report(
    host: &McpServices<'_>,
    ctx: &TenantCtx,
    tool: &str,
    args: &Value,
    id: &Value,
    key: Option<&str>,
    now: i64,
) -> Result<Value, ProblemDetails> {
    let ctx = crate::authz_queries::report_context(host.authz, ctx, now)?;
    let scope = scope(&ctx)?;
    let request = match key {
        Some(k) => jcs_sha256_hex(&(&scope, "key", k)),
        None if id.is_string() || id.is_i64() || id.is_u64() => {
            jcs_sha256_hex(&(&scope, "rpc", id))
        }
        None => return Err(invalid("tool invocation requires an id or idempotency key")),
    }
    .map_err(invalid)?;
    let fingerprint = jcs_sha256_hex(&(tool, args)).map_err(invalid)?;
    let stored = project(host.semantic_query, &ctx, &request).await?.data;
    if let Some(event) = stored.get("event").filter(|e| !e.is_null()) {
        if event["metadata"]["fingerprint"] != fingerprint {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "request identifier already committed with different parameters",
            )
            .with_status(409));
        }
        return Ok(event["result"].clone());
    }
    let period = args["period"]
        .as_str()
        .ok_or_else(|| invalid("missing report month"))?;
    let first = BusinessDate::parse(&format!("{period}-01"))
        .map_err(invalid)?
        .inner();
    let book = if tool == WHATIF { "MGMT" } else { "RSBU" };
    let mut filters = json!({"bookCode":book,"currency":stored["currency"],"period":{"start":first.to_string(),"end":first.last_of_month().to_string()}});
    let view = match tool {
        CHECKS => {
            filters = json!({"bookCode":book, "postingPeriod":period});
            "analytics.month_close_findings"
        }
        WHATIF => {
            filters["scenario"] = args["scenario"].clone();
            "analytics.whatif_projection"
        }
        PREVIEW => {
            if let Some(postings) = args.get("postings") {
                filters["postings"] = postings.clone();
            }
            "analytics.month_close_osv"
        }
        _ => "reports.osv",
    };
    let query = QueryRequest {
        view_key: view.into(),
        filters,
        cursor: None,
        limit: 5000,
    };
    let page = host.semantic_query.execute(&ctx, query).await?;
    if page.next_cursor.is_some() {
        return Err(invalid("report exceeds export row limit"));
    }
    let scrubbed = host
        .authz
        .with_lock(|s| s.scrub_json_for_session(&ctx.org_id, &ctx.session_id, &page.data))?;
    let event_id = PrefixedUlid::generate("evt").map_err(invalid)?;
    let mut metadata = json!({"fingerprint":fingerprint,"request":request,"scope":scope});
    let result = if tool == EXPORT {
        let pin = scrubbed["pinnedWatermark"]
            .as_str()
            .ok_or_else(|| invalid("missing report watermark"))?
            .to_owned();
        let rows = scrubbed["rows"]
            .as_array()
            .ok_or_else(|| invalid("missing report rows"))?
            .clone();
        let bytes = tokio::task::spawn_blocking(move || {
            aifina_render::skd_pivot_xlsx::render_report("OSV", &pin, &rows, false)
        })
        .await
        .map_err(invalid)?
        .map_err(invalid)?;
        let put = host
            .custody
            .put_immutable_blob(&ctx.org_id, &bytes, XLSX, &request)
            .await?;
        metadata["claim"] =
            serde_json::to_value(ClaimCheck::try_from(put).map_err(invalid)?).map_err(invalid)?;
        json!({"content":[{"type":"resource_link","name":"OSV.xlsx","mimeType":XLSX,"uri":format!("{RESOURCE}{}",event_id.ulid_body())}],"isError":false})
    } else {
        json!({"content":[{"type":"text","text":canonicalize_jcs_string(&scrubbed).map_err(invalid)?}],"isError":false})
    };
    let result=match JcsBudget::Result.encode(&result){
        Ok(bytes)=>String::from_utf8(bytes).map_err(invalid)?,
        Err(PageError::TooLarge(_))=>canonicalize_jcs_string(&json!({"isError":true,"content":[{"type":"text","text":"RESULT_BUDGET_EXCEEDED"}],"hint":"Narrow the filters or request an export."})).map_err(invalid)?,
        Err(e)=>return Err(invalid(e))
    };
    let receipt = Evidence {
        id: event_id,
        tool: tool.into(),
        arguments: canonicalize_jcs_string(args).map_err(invalid)?,
        result,
        metadata: canonicalize_jcs_string(&metadata).map_err(invalid)?,
    }
    .record(host.command_bus, &ctx, request, &fingerprint)
    .await?;
    receipt.data.get("toolResult").cloned().ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.internal.unexpected",
            "missing committed tool result",
        )
    })
}

pub(super) async fn resource(
    host: &McpServices<'_>,
    ctx: &TenantCtx,
    params: &Value,
    now: i64,
) -> Result<Value, ProblemDetails> {
    let (_, denial) = host.authz.evaluate_and_record_trace(
        ctx,
        "report.export.download",
        &Default::default(),
        now,
    )?;
    if let Some(e) = denial {
        return Err(e);
    }
    let ctx = crate::authz_queries::report_context(host.authz, ctx, now)?;
    let uri = params["uri"]
        .as_str()
        .ok_or_else(|| invalid("missing export URI"))?;
    let suffix = uri
        .strip_prefix(RESOURCE)
        .ok_or_else(|| invalid("invalid export URI"))?;
    let id = PrefixedUlid::parse_with_prefix("evt", &format!("evt_{suffix}")).map_err(invalid)?;
    let page = project(host.semantic_query, &ctx, id.as_str()).await?;
    let meta = &page.data["event"]["metadata"];
    if meta["scope"] != scope(&ctx)? {
        return Err(forbidden());
    }
    let claim = &meta["claim"];
    verify(host, &ctx, claim["uri"].as_str().ok_or_else(forbidden)?).await?;
    Ok(
        json!({"contents":[{"uri":uri,"mimeType":"application/json","text":canonicalize_jcs_string(claim).map_err(invalid)?}]}),
    )
}

/// Tool 022 accepts one statement and the signed bank-source projection for that statement.
pub(super) async fn categorize(
    host: &McpServices<'_>,
    ctx: &TenantCtx,
    params: &Value,
    key: Option<&str>,
) -> Result<Value, ProblemDetails> {
    let source = &params["_meta"]["bankScenario"];
    JcsBudget::Arguments.encode(source).map_err(invalid)?;
    let steps = source["plan"]["steps"]
        .as_array()
        .ok_or_else(|| invalid("signed bank scenario required"))?;
    if steps.len() != 1 || steps[0]["txId"] != params["arguments"]["transaction_id"] {
        return Err(invalid("signed statement differs from the tool target"));
    }
    let request = jcs_sha256_hex(&(scope(ctx)?, key, &source["plan"]["runId"])).map_err(invalid)?;
    let receipt = host
        .command_bus
        .dispatch(
            ctx,
            aifina_ports::CommandEnvelope {
                command_key: aifina_store_sqlite::adapters::scenario::START.into(),
                idempotency_key: request,
                payload: source.clone(),
            },
        )
        .await?;
    let result = host
        .authz
        .with_lock(|s| s.scrub_json_for_session(&ctx.org_id, &ctx.session_id, &receipt.data))?;
    Ok(
        json!({"content":[{"type":"text","text":canonicalize_jcs_string(&result).map_err(invalid)?}],"isError":false}),
    )
}
