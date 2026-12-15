//! Application profile of the stateless MCP transport.
mod documents;
mod exports;
mod runtime;
use super::{
    ApiState, McpJsonRpcRequest, McpServices, budget_problem, catalog, federation,
    pagination::JcsBudget,
};
use crate::{
    middleware::PipelineRequestContext,
    wire::{jcs_json_response, jcs_problem_response},
};
use aifina_app_mcp::{
    approval::{Binding, denied},
    catalog::{ACTIVE, COMMIT, discovery},
    policy::{self, SafePageBuilder, ZeroRawNumberValidator},
};
use aifina_core::{ActorKind, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, jcs_sha256_hex};
use aifina_ports::{CommandEnvelope, QueryRequest};
use axum::{
    Extension,
    body::Body,
    extract::{Path, State},
    http::{Response, StatusCode},
};
pub(crate) use runtime::Runtime;
use serde_json::{Value, json};
use std::sync::Arc;
type Result<T> = std::result::Result<T, ProblemDetails>;
fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string()).with_status(422)
}
fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| invalid(k))
}

#[utoipa::path(post,path="/api/v1/ai/runs/{id}/cancel",tag="assistant",params(("id"=String,Path,description="Active run identifier")),responses((status=200,description="Scoped cancellation result"),(status=403,description="Access denied")))]
pub(crate) async fn cancel_ai_run(
    State(state): State<Arc<ApiState>>,
    Extension(p): Extension<PipelineRequestContext>,
    Path(id): Path<String>,
) -> Response<Body> {
    match state.authz.cancel_ai_run(&p.tenant_ctx, &id) {
        Ok(cancelled) => jcs_json_response(StatusCode::OK, &json!({"cancelled":cancelled}), &[]),
        Err(e) => jcs_problem_response(&e),
    }
}
#[utoipa::path(post,path="/api/v1/ai/mcp",tag="assistant",params(("Mcp-Method"=String,Header,description="JSON-RPC method including app/approve"),("Mcp-Name"=String,Header,description="Tool name, resource URI or dash"),("Mcp-Protocol-Version"=String,Header,description="2026-07-28")),request_body(content=Object,description="App profile JSON-RPC envelope. Submit the reviewed draft and proofToken to app/approve, then supply draft and approval_token to app__commit_approved."),responses((status=200,description="App MCP result or human approval"),(status=403,description="Forbidden or invalid approval")))]
pub(crate) async fn app_mcp(
    State(state): State<Arc<ApiState>>,
    Extension(p): Extension<PipelineRequestContext>,
    headers: axum::http::HeaderMap,
) -> Response<Body> {
    let mut p = p;
    if let Some(o) = p.parsed_body.as_object_mut() {
        let params = o.entry("params").or_insert_with(|| json!({}));
        if let Some(map) = params.as_object_mut() {
            map.insert("profile".into(), json!("app"));
        } else {
            return jcs_problem_response(&invalid("params"));
        }
    }
    crate::router::endpoints::handle_mcp_v1(headers, State(state), Extension(p)).await
}

pub(super) fn matches(req: &McpJsonRpcRequest) -> bool {
    let name = req.params["name"].as_str().unwrap_or("").replace("__", ".");
    req.params["profile"] == "app"
        || (req.method == "resources/read"
            && req.params["uri"]
                .as_str()
                .is_some_and(|u| u.starts_with(exports::PREFIX)))
        || matches!(req.method.as_str(), "cancel_ai_run" | "app/approve")
        || (req.method == "tools/call"
            && (ACTIVE.contains(&name.as_str())
                || matches!(name.as_str(), COMMIT | "ui.highlight_control")))
}
pub(super) async fn dispatch(
    host: &McpServices<'_>,
    state: Option<&ApiState>,
    ctx: &TenantCtx,
    req: McpJsonRpcRequest,
    now: i64,
) -> Response<Body> {
    let call = Call {
        host,
        state,
        ctx,
        now,
    };
    match call.invoke(&req).await {
        Ok(result) => jcs_json_response(
            StatusCode::OK,
            &json!({"id":req.id,"jsonrpc":"2.0","result":result}),
            &[],
        ),
        Err(e) => jcs_problem_response(&e),
    }
}
struct Call<'a> {
    host: &'a McpServices<'a>,
    state: Option<&'a ApiState>,
    ctx: &'a TenantCtx,
    now: i64,
}
impl Call<'_> {
    fn permit(&self, ability: &str) -> Result<()> {
        policy::guard(ability, &self.ctx.active_role_id)?;
        let (_, deny) = self.host.authz.evaluate_and_record_trace(
            self.ctx,
            ability,
            &Default::default(),
            self.now,
        )?;
        deny.map_or(Ok(()), Err)
    }
    async fn invoke(&self, req: &McpJsonRpcRequest) -> Result<Value> {
        let p = &req.params;
        let ctx = self.ctx;
        let app = &self.host.authz.app;
        if req.jsonrpc != "2.0" {
            return Err(invalid("jsonrpc"));
        }
        self.host.authz.compile_snapshot_for_ctx(ctx, self.now)?;
        match req.method.as_str() {
            "tools/list" => {
                return serde_json::to_value(discovery(catalog::wire_name).map_err(invalid)?)
                    .map_err(invalid);
            }
            "cancel_ai_run" => {
                return Ok(json!({"cancelled":self.host.authz.cancel_ai_run(ctx,field(p,"id")?)?}));
            }
            "resources/read" => return self.resource(field(p, "uri")?),
            "app/approve" => return self.approval(p, true).await,
            "tools/call" => {}
            _ => return Err(invalid("method")),
        }
        let name = field(p, "name")?.replace("__", ".");
        let args = &p["arguments"];
        if name == COMMIT {
            return self.approval(args, false).await;
        }
        policy::guard(&name, &ctx.active_role_id)?;
        if let Some(command) = args["command"].as_str() {
            policy::guard(command, &ctx.active_role_id)?
        }
        catalog::context_keys::validate(p, "")?;
        JcsBudget::Arguments.encode(args).map_err(budget_problem)?;
        if !aifina_app_mcp::catalog::accepts(&name, args) {
            return Err(invalid("arguments do not match tool schema"));
        }
        match name.as_str() {
            "app.discover_capabilities" => {
                let manifest = app.manifest.0.load();
                let screens: Vec<_> = manifest
                    .iter()
                    .filter(|(_, a)| self.permit(a).is_ok())
                    .map(|(k, _)| k)
                    .collect();
                federation::scrub(self.host, ctx, &json!({"targets":screens}))
            }
            "doc.stage_draft" => self.stage(&args["draft"]).await,
            "doc.propose_commit" => self.propose(field(args, "docId")?).await,
            "ui.navigate" | "ui.open_report" | "ui.highlight_control" => {
                if name == "ui.highlight_control" && ctx.actor_kind != ActorKind::Human {
                    return Err(federation::denied());
                }
                let target = field(args, "target")?;
                let manifest = app.manifest.0.load();
                self.permit(manifest.get(target).ok_or_else(federation::denied)?)?;
                self.directive(&name, args, json!({"target":target}))
            }
            "data.search_entities" | "data.run_semantic_query" | "ui.render_inline_table" => {
                let id = p["runId"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| match req.id.as_ref()? {
                        Value::Number(n) => Some(n.to_string()),
                        Value::String(s) => Some(s.clone()),
                        _ => None,
                    })
                    .ok_or_else(|| invalid("runId"))?;
                self.host
                    .authz
                    .run_cancellable_read(ctx, &id, self.read(&name, args))
                    .await
            }
            _ => Err(federation::denied()),
        }
    }
    fn directive(&self, name: &str, args: &Value, data: Value) -> Result<Value> {
        let epoch = field(args, "screenEpoch")?
            .parse::<u64>()
            .map_err(invalid)?;
        Ok(
            json!({"content":[],"_meta":{"uiDirective":{"version":"1","kind":name,"expectedOrgId":self.ctx.org_id,"expectedPersonaEpoch":self.ctx.policy_epoch,"expectedScreenEpoch":epoch,"applyIfBackground":false,"payload":data}}}),
        )
    }
    async fn query(&self, key: &str, filters: Value) -> Result<Value> {
        let page = self
            .host
            .semantic_query
            .execute(
                self.ctx,
                QueryRequest {
                    view_key: key.into(),
                    filters,
                    cursor: None,
                    limit: 45000,
                },
            )
            .await?;
        if page.next_cursor.is_some() {
            return Err(invalid("Narrow the selection before aggregating"));
        }
        Ok(page.data)
    }
    async fn read(&self, name: &str, args: &Value) -> Result<Value> {
        let ctx = self.ctx;
        let (view, filters) = if name == "data.search_entities" {
            ("docs.workbench.search", json!({"id":field(args,"query")?}))
        } else {
            (field(args, "viewKey")?, args["filters"].clone())
        };
        policy::guard(view, &ctx.active_role_id)?;
        policy::filters(&filters, &ctx.active_role_id)?;
        self.host.authz.app.check_categories(ctx, &filters)?;
        let ability = match view {
            "org.current" | "org.direction.tree" => "org.profile.read",
            "doc.header" | "docs.workbench.search" | "docs.workbench.drafts" => "doc.primary.read",
            "payroll.summary" => "payroll.summary.read",
            _ => return Err(federation::denied()),
        };
        self.permit(ability)?;
        self.host.authz.app.taint(ctx, true)?;
        let mut data = self.query(view, filters).await?;
        if let Some(rows) = data
            .as_array()
            .or_else(|| data["items"].as_array())
            .or_else(|| data["rows"].as_array())
        {
            let claim = if rows.len() > 15 {
                Some(self.export(rows, ability).await?)
            } else {
                None
            };
            let page =
                serde_json::to_value(SafePageBuilder::build(rows, claim)?).map_err(invalid)?;
            data = page;
        }
        if let Some(text) = args["narrative"].as_str() {
            let mut metrics = std::collections::BTreeMap::new();
            if let Some(total) = data.get("total").filter(|v| !v.is_null()) {
                metrics.insert(
                    "total".into(),
                    serde_json::from_value(total.clone()).map_err(invalid)?,
                );
            }
            let narrative = ZeroRawNumberValidator::validate(text, &metrics)?;
            data.as_object_mut()
                .ok_or_else(|| invalid("table"))?
                .insert("narrative".into(), json!(narrative));
        }
        let mut result = federation::scrub(self.host, ctx, &data)?;
        if name == "ui.render_inline_table" {
            result["_meta"] = self.directive(name, args, data)?["_meta"].take();
        }
        Ok(result)
    }
}
