//! Signed contract milestones admitted to the organization's procurement writer.
use super::attendance;
use crate::{
    ApiState,
    idempotency::validate_idempotency_key,
    middleware::{PipelineRequestContext, current_epoch_secs},
    wire::{jcs_json_response, jcs_problem_response},
};
use aifina_bridges::{
    procurement::Fact,
    sibling::{deal::invalid, denied, unavailable},
};
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes, scan_json_strict};
use aifina_ports::{CommandBus, CommandEnvelope, FileCustodyPort, XsdValidator};
use aifina_store_sqlite::{
    adapters::procurement::{Admission, COMMAND, Contract},
    standalone_db_opener::SqliteLifecycleHost,
};
use axum::{
    extract::{Extension, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde::Deserialize;
use std::{collections::HashMap, sync::Arc};
pub(crate) const PATH: &str = "/api/v1/seams/procurement/contracts";
type Result<T> = std::result::Result<T, ProblemDetails>;
#[derive(Default)]
pub(crate) struct Host {
    pub(crate) bindings: attendance::Host,
    contracts: HashMap<String, HashMap<String, Contract>>,
    local: Option<Arc<SqliteLifecycleHost>>,
    validator: Option<Arc<dyn XsdValidator>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    bindings: serde_json::Value,
    contracts: HashMap<String, HashMap<String, Contract>>,
    schema_dir: std::path::PathBuf,
}
impl Host {
    pub(crate) fn configure(&mut self, raw: &[u8]) -> Result<()> {
        scan_json_strict(raw).map_err(invalid)?;
        let c: Config = serde_json::from_slice(raw).map_err(invalid)?;
        let worker = aifina_parser_sandbox::resolve_parser_worker_binary()
            .ok_or_else(|| unavailable("missing parser worker"))?;
        let validator = aifina_parser_sandbox::SandboxedParserHost::new(
            worker,
            Some(c.schema_dir.canonicalize().map_err(unavailable)?),
        );
        self.bindings
            .configure(&canonicalize_jcs_bytes(&c.bindings).map_err(invalid)?)?;
        self.validator = Some(Arc::new(validator));
        self.contracts = c.contracts;
        Ok(())
    }
}
impl ApiState {
    /// Enable signed procurement on a standalone financial writer and organization vault.
    pub fn configure_procurement_sqlite(
        &mut self,
        host: Arc<SqliteLifecycleHost>,
        custody: Arc<dyn FileCustodyPort>,
        config: &[u8],
    ) -> Result<()> {
        if self.placement_router.is_some() || host.is_read_only() {
            return Err(unavailable(
                "procurement requires writable standalone placement",
            ));
        }
        self.sibling.procurement.configure(config)?;
        self.sibling.procurement.local = Some(host);
        self.custody = custody;
        Ok(())
    }
}
pub(crate) fn admit(
    s: &ApiState,
    ctx: &TenantCtx,
    kid: &str,
    system: &str,
    raw: &[u8],
    now: i64,
) -> Result<Admission> {
    if let Some(p) = s
        .authz
        .evaluate_and_record_trace(ctx, "doc.primary.post", &Default::default(), now)?
        .1
    {
        return Err(p);
    }
    let fact = Fact::parse(raw)?;
    let host = &s.sibling.procurement;
    let contract = host
        .contracts
        .get(kid)
        .and_then(|c| c.get(&fact.contract_uuid))
        .ok_or_else(denied)?;
    Admission::signed(
        ctx,
        system,
        raw,
        contract.clone(),
        s.custody.clone(),
        host.validator
            .clone()
            .ok_or_else(|| unavailable("missing procurement validator"))?,
    )
}
#[utoipa::path(post,path="/api/v1/seams/procurement/contracts",tag="procurement",operation_id="importProcurementContract",security(("wireSignature"=[])),params(("Idempotency-Key"=String,Header)),request_body(content=Object,description="Signed procurement milestone"),responses((status=200,description="Committed milestone or original receipt"),(status=401,description="Invalid wire signature"),(status=403,description="Contract or posting authority denied"),(status=409,description="Conflicting milestone"),(status=422,description="Invalid contract profile or evidence")))]
pub(crate) async fn import(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Extension(a): Extension<Admission>,
    h: HeaderMap,
) -> Response {
    let result = async {
        let mut keys = h.get_all("Idempotency-Key").iter();
        let key = validate_idempotency_key(keys.next().and_then(|v| v.to_str().ok()))?;
        if keys.next().is_some() {
            return Err(invalid("ambiguous idempotency key"));
        }
        let cmd = CommandEnvelope {
            command_key: COMMAND.into(),
            idempotency_key: key.into(),
            payload: c.parsed_body,
        };
        let now = current_epoch_secs(&s).saturating_mul(1000);
        if let Some(router) = &s.placement_router {
            aifina_store_pg::adapters::procurement::Writer(
                router,
                &a,
                now,
                c.held_shared_pod_permit,
            )
            .dispatch(&c.tenant_ctx, cmd)
            .await
        } else {
            let host = s
                .sibling
                .procurement
                .local
                .as_deref()
                .ok_or_else(|| unavailable("missing procurement writer"))?;
            aifina_store_pg::adapters::procurement::LocalWriter(host, &a, now)
                .dispatch(&c.tenant_ctx, cmd)
                .await
        }
    }
    .await;
    match result {
        Ok(r) => jcs_json_response(
            StatusCode::OK,
            &r,
            &[("X-Idempotency-Replayed", r.idempotency_replayed.to_string())],
        ),
        Err(p) => jcs_problem_response(&p),
    }
}
