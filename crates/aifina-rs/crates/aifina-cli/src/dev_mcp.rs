use super::*;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::json;
const CATALOG: &str =
    include_str!("../../../../../plan/examples/schemas/aifina-dev-mcp-tools.v1.schema.json");
struct Dev {
    tools: Vec<Tool>,
    schema: jsonschema::Validator,
}
impl Dev {
    fn new() -> Result<Self> {
        let v = parse(CATALOG)?;
        let tools = v["oneOf"]
            .as_array()
            .ok_or_else(|| invalid("missing tool schemas"))?
            .iter()
            .map(|t| {
                let p = &t["properties"];
                let tool = json!({"name":p["toolName"]["const"],"inputSchema":p["arguments"]});
                serde_json::from_value(tool).map_err(invalid)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            tools,
            schema: jsonschema::validator_for(&v).map_err(invalid)?,
        })
    }
}
impl ServerHandler for Dev {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new("aifina-dev-mcp", env!("CARGO_PKG_VERSION")),
        )
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.clone()))
    }
    async fn call_tool(
        &self,
        req: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        let args = Value::Object(req.arguments.unwrap_or_default());
        let res = match self
            .schema
            .validate(&json!({"toolName":req.name,"arguments":args}))
        {
            Ok(()) => tools::invoke(&req.name, &args).await,
            Err(e) => Err(invalid(e)),
        };
        let content = |raw: std::result::Result<String, aifina_core::JcsError>| {
            raw.map(|s| vec![ContentBlock::text(s)])
                .map_err(|e| ErrorData::internal_error(e.to_string(), None))
        };
        Ok(match res {
            Ok(v) => CallToolResult::success(content(canonicalize_jcs_string(&v))?),
            Err(p) => CallToolResult::error(content(canonicalize_jcs_string(&p))?),
        }
        .into())
    }
}
pub(super) async fn serve() -> Result<()> {
    let server = Dev::new()?
        .serve(rmcp::transport::stdio())
        .await
        .map_err(invalid)?;
    server.waiting().await.map_err(invalid)?;
    Ok(())
}
