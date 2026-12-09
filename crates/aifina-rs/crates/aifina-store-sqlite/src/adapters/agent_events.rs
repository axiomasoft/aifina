//! Agent evidence committed with its command receipt. Both stores use the same
//! statements and bind the organization and tenant from the verified context.
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::{
    CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

/// Internal command name. The result is supplied only by the authorized MCP invocation.
pub const RECORD: &str = "agent.record_tool_result";
/// Internal projection for replay, export resolution and organization currency.
pub const LOOKUP: &str = "agent.tool_evidence";

/// Trusted execution output, outside the externally constructible command payload.
#[derive(Clone)]
pub struct Evidence {
    /// Immutable event identifier.
    pub id: PrefixedUlid,
    /// Registered tool name.
    pub tool: String,
    /// Canonical input arguments.
    pub arguments: String,
    /// Canonical bounded MCP result.
    pub result: String,
    /// Canonical claim-check and request fingerprint.
    pub metadata: String,
}

tokio::task_local! { static OUTPUT: Evidence; }
tokio::task_local! { static READ_ACCESS: (); }

/// Execute the internal lookup through the installed semantic query stack.
pub async fn project(
    query: &dyn SemanticQuery,
    ctx: &TenantCtx,
    id: &str,
) -> Result<QueryPage, ProblemDetails> {
    let request = QueryRequest {
        view_key: LOOKUP.into(),
        filters: json!({"event":id}),
        cursor: None,
        limit: 1,
    };
    READ_ACCESS.scope((), query.execute(ctx, request)).await
}

/// Reject arbitrary queries against the private evidence projection.
pub fn authorize_lookup() -> Result<(), ProblemDetails> {
    READ_ACCESS.try_with(|_| ()).map_err(|_| denied())
}

fn failure(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.agent.storage_failed", e.to_string()).with_status(500)
}

impl Evidence {
    /// Co-commit the prepared result via the installed command bus. Only stable
    /// request fields enter the idempotency fingerprint.
    pub async fn record(
        self,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        key: String,
        fingerprint: &str,
    ) -> Result<CommandReceipt, ProblemDetails> {
        let cmd = CommandEnvelope {
            command_key: RECORD.into(),
            idempotency_key: key,
            payload: json!({"fingerprint":fingerprint}),
        };
        OUTPUT.scope(self, bus.dispatch(ctx, cmd)).await
    }

    /// Access evidence only inside its command dispatch.
    pub fn current<T>(f: impl FnOnce(&Self) -> T) -> Result<T, ProblemDetails> {
        OUTPUT.try_with(f).map_err(|_| {
            ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "tool evidence requires an authorized invocation",
            )
            .with_status(403)
        })
    }

    /// Result envelope used by both command receipt implementations.
    pub fn receipt(&self) -> Result<String, ProblemDetails> {
        let result: Value = serde_json::from_str(&self.result).map_err(failure)?;
        canonicalize_jcs_string(&json!({"aggregateId":self.id,"toolResult":result}))
            .map_err(failure)
    }
}

/// Parent ownership also supports legacy standalone databases with a derived tenant ID.
pub const ORG: &str = "SELECT functional_currency FROM core_organization WHERE id=$1 AND (tenant_account_id=$2 OR (tenant_account_id IS NULL AND substr(id,5)=substr($2,5)))";
/// Create the agent's execution session on first authorized call.
pub const SESSION: &str = "INSERT INTO agt_session(org_id,id,actor_id,created_at_ms) VALUES($1,$2,$3,$4) ON CONFLICT(org_id,id) DO NOTHING";
/// Start a run for this direct invocation.
pub const RUN: &str = "INSERT INTO agt_run(org_id,id,session_id,started_at_ms,disclosed_tools_count) SELECT org_id,$2,id,$4,0 FROM agt_session WHERE org_id=$1 AND id=$3 AND actor_id=$5";
/// Append the immutable arguments, result and claim-check.
pub const EVENT: &str = "INSERT INTO agt_events(org_id,id,run_id,tool_name,created_at_ms,arguments,result,metadata) VALUES($1,$2,$2,$3,$4,$5,$6,$7)";
/// Look up one event in the authenticated session for a resource or replay.
pub const READ: &str = "SELECT e.metadata,e.result FROM agt_events e JOIN agt_run r ON (r.org_id,r.id)=(e.org_id,e.run_id) JOIN agt_session s ON (s.org_id,s.id)=(r.org_id,r.session_id) WHERE e.org_id=$1 AND s.id=$3 AND s.actor_id=$4 AND ";

fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.permission_denied",
        "organization outside tenant scope",
    )
    .with_status(403)
}

/// Package an authorized store lookup.
pub fn page(
    currency: Option<String>,
    row: Option<(String, String)>,
) -> Result<QueryPage, ProblemDetails> {
    let currency = currency.ok_or_else(denied)?;
    let event = row
        .map(|(meta, result)| -> Result<_, ProblemDetails> {
            Ok(
                json!({"metadata":serde_json::from_str::<Value>(&meta).map_err(failure)?,
            "result":serde_json::from_str::<Value>(&result).map_err(failure)?}),
            )
        })
        .transpose()?;
    Ok(QueryPage {
        data: json!({"currency":currency,"event":event}),
        next_cursor: None,
    })
}

/// Read the organization's functional currency and a previously committed event.
pub fn lookup(db: &Connection, ctx: &TenantCtx, id: &str) -> Result<QueryPage, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let currency = db
        .query_row(ORG, [org, ctx.tenant_id.as_str()], |r| r.get(0))
        .optional()
        .map_err(failure)?;
    let predicate = if id.starts_with("evt_") {
        "e.id=$2"
    } else {
        "e.metadata->>'request'=$2"
    };
    let event=db.query_row(&format!("{READ}{predicate}"),rusqlite::named_params!{"$1":org,"$2":id,"$3":ctx.session_id.as_str(),"$4":ctx.actor_id.as_str()},|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(failure)?;
    page(currency, event)
}

/// Append inside the native command bus's LocalImmediateTx.
pub fn append(
    tx: &crate::standalone_db_opener::LocalImmediateTx,
    ctx: &TenantCtx,
    now: i64,
) -> Result<String, ProblemDetails> {
    let db = tx.conn().map_err(failure)?;
    let org = ctx.org_id.as_str();
    let _currency: String = db
        .query_row(ORG, [org, ctx.tenant_id.as_str()], |r| r.get(0))
        .optional()
        .map_err(failure)?
        .ok_or_else(denied)?;
    Evidence::current(|e| {
        let id = e.id.as_str();
        let session = ctx.session_id.as_str();
        let actor = ctx.actor_id.as_str();
        db.execute(SESSION, params![org, session, actor, now])
            .map_err(failure)?;
        db.execute(
            RUN,
            rusqlite::named_params! {"$1":org,"$2":id,"$3":session,"$4":now,"$5":actor},
        )
        .map_err(failure)?;
        db.execute(
            EVENT,
            params![org, id, e.tool, now, e.arguments, e.result, e.metadata],
        )
        .map_err(failure)?;
        e.receipt()
    })?
}
