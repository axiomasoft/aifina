//! Authorized report execution, durable replay and org-scoped export resources.
use super::{
    McpServices,
    claim_check::{ClaimCheck, ClaimCheckUri},
    pagination::{JcsBudget, PageError},
};
use crate::copilots::assistant_provider::denied;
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
    params: &Value,
    id: &Value,
    key: Option<&str>,
    now: i64,
) -> Result<Value, ProblemDetails> {
    let ctx = crate::authz_queries::report_context(host.authz, ctx, now)?;
    let initial_rules_version = if tool == CHECKS {
        if ctx.visible_direction_ids != "*" || !ctx.read_sensitive {
            return Err(forbidden());
        }
        Some(
            host.authz
                .with_lock(|st| Ok(st.registry.rules_version(&ctx.org_id)))?,
        )
    } else {
        None
    };
    let scope = scope(&ctx)?;
    let request = match key {
        Some(k) => jcs_sha256_hex(&(&scope, "key", k)),
        None if id.is_string() || id.is_i64() || id.is_u64() => {
            jcs_sha256_hex(&(&scope, "rpc", id))
        }
        None => return Err(invalid("tool invocation requires an id or idempotency key")),
    }
    .map_err(invalid)?;
    let selected = params["_meta"]["assistant"]
        .as_str()
        .unwrap_or("deterministic");
    let provider = if selected == "deterministic" {
        None
    } else {
        let provider = host.assistant.ok_or_else(denied)?;
        Some((provider, provider.select(selected)?))
    };
    let stored = project(host.semantic_query, &ctx, &request).await?.data;
    let mut vault = crate::copilots::assistant_transport::SessionVault::load(
        &ctx,
        host,
        stored["sessionCipher"].as_str(),
    )?;
    let mut restored = params["arguments"].clone();
    vault.restore(&mut restored);
    let args = &restored;
    aifina_authz::BoundaryFreePayloadValidator::validate_json(args, "")?;
    if let Some(def) = super::catalog::ToolCatalog::canonical()?.get(tool) {
        def.validate_arguments(args)?;
    }
    let fingerprint = if selected == "deterministic" {
        jcs_sha256_hex(&(tool, args))
    } else {
        jcs_sha256_hex(&(tool, args, selected))
    }
    .map_err(invalid)?;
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
    use aifina_ports::assistant_metering::{MeteringIntent, ProviderDecision};
    use aifina_store_sqlite::adapters::assistant_metering::{Change, Transition};
    use aifina_store_sqlite::licensing::SqliteEntitlementStore as Store;
    let stable =
        |prefix| PrefixedUlid::parse(&Store::deterministic_ulid(prefix, &request)).map_err(invalid);
    let event_id = stable("evt")?;
    let intent = MeteringIntent {
        run: event_id.clone(),
        plan: stable("pln")?,
        step: 0,
        fingerprint: fingerprint.clone(),
        decision: ProviderDecision::Deterministic,
        reserve: 0,
        provider_terms: None,
        expires_at_ms: now
            .checked_add(300)
            .and_then(|v| v.checked_mul(1000))
            .ok_or_else(|| invalid("Invalid metering deadline"))?,
    };
    Change::open(intent.clone())
        .commit(host.command_bus, &ctx)
        .await?;
    if params["_meta"]["cancel"] == true {
        let w = &stored["window"];
        let field = |k: &str| {
            w[k].as_str()
                .ok_or_else(|| invalid("No provider reservation to cancel"))
        };
        let cancel = Transition::Release.for_window(field("key")?, field("fingerprint")?);
        let receipt = cancel.commit(host.command_bus, &ctx).await?;
        return Ok(
            json!({"isError":false,"content":[],"receipt":receipt.cmd_receipt_id,"state":"released"}),
        );
    }
    let page = host.semantic_query.execute(&ctx, query).await?;
    if page.next_cursor.is_some() {
        return Err(invalid("report exceeds export row limit"));
    }
    let mut scrubbed = page.data;
    vault.mask(&mut scrubbed);
    if tool == CHECKS {
        let fresh = crate::authz_queries::report_context(host.authz, &ctx, now)?;
        let fresh_rules_version = host
            .authz
            .with_lock(|st| Ok(st.registry.rules_version(&ctx.org_id)))?;
        if fresh.visible_direction_ids != ctx.visible_direction_ids
            || fresh.read_sensitive != ctx.read_sensitive
            || fresh.visible_direction_ids != "*"
            || !fresh.read_sensitive
            || Some(fresh_rules_version) != initial_rules_version
        {
            return Err(forbidden());
        }
        scrubbed = super::close_findings_guard::filter_close_findings(
            scrubbed,
            ctx.org_id.as_str(),
            book,
            period,
        )?;
    }
    let mut masked_args = args.clone();
    vault.mask(&mut masked_args);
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
        metadata["claim"]["pinnedWatermark"] = scrubbed["pinnedWatermark"].clone();
        json!({"content":[{"type":"resource_link","name":"OSV.xlsx","mimeType":XLSX,"uri":format!("{RESOURCE}{}",event_id.ulid_body())}],"isError":false})
    } else {
        json!({"content":[{"type":"text","text":canonicalize_jcs_string(&scrubbed).map_err(invalid)?}],"isError":false})
    };
    let mut result = result;
    if let Some((provider, decision)) = provider {
        let mut intent = intent;
        intent.decision = decision;
        // Only the approved tool, month and bounded result count enter the explanation prompt.
        // Detailed report lines can contain payroll and never enter this provider request.
        let mut prompt = json!({"tool":tool,"period":period,"resultCount":scrubbed["rows"].as_array().map(Vec::len)});
        vault.mask(&mut prompt);
        let text = provider
            .explain(host, &ctx, intent, &prompt, &stored["window"], &mut vault)
            .await?;
        result["content"]
            .as_array_mut()
            .ok_or_else(|| invalid("Invalid report content"))?
            .push(json!({"type":"text","text":text}));
    }
    let result=match JcsBudget::Result.encode(&result){
        Ok(bytes)=>String::from_utf8(bytes).map_err(invalid)?,
        Err(PageError::TooLarge(_))=>canonicalize_jcs_string(&json!({"isError":true,"content":[{"type":"text","text":"RESULT_BUDGET_EXCEEDED"}],"hint":"Narrow the filters or request an export."})).map_err(invalid)?,
        Err(e)=>return Err(invalid(e))
    };
    let receipt = Evidence {
        id: event_id,
        vault: vault.snapshot()?,
        tool: tool.into(),
        arguments: canonicalize_jcs_string(&masked_args).map_err(invalid)?,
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

pub(in crate::mcp) fn is_forbidden_mcp_tool(tool_name: &str) -> bool {
    let logical = tool_name.replace("__", ".");
    let tool_name = logical.as_str();
    aifina_authz::is_ai_forbidden_key(tool_name.strip_prefix("aifina.").unwrap_or(tool_name))
        || matches!(
            tool_name,
            "aifina.bank.push_payment_order_draft"
                | "aifina.bank.draft.push_unsigned"
                | "aifina.bank.payment.sign_send"
                | "aifina.bank.draft.push_signed"
                | "aifina.tax.declaration.sign_submit"
                | "aifina.edo.document.sign_ukep"
                | "aifina.ledger.period.hard_seal"
                | "aifina.pii.subject.shred"
                | "aifina.authz.role.grant"
                | "aifina.lic.envelope.override"
        )
}
