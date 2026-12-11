//! Agent evidence committed with its command receipt. Both stores use the same
//! statements and bind the organization and tenant from the verified context.
use super::tax::transaction::Transaction;
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::{
    CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_tax::ports::TaxStorePort;
use futures_util::FutureExt;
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
    /// Session dictionary for the same committed result.
    pub vault: super::assistant_metering::VaultUpdate,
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
fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.permission_denied",
        "organization outside tenant scope",
    )
    .with_status(403)
}

/// Execute a session-owned projection on the active database transaction.
pub async fn read(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &str,
    postgres: bool,
) -> Result<QueryPage, ProblemDetails> {
    if id == super::assistant_metering::PENDING {
        aifina_tax::adapters::dispatch::verify_org(db, ctx).await?;
        return super::assistant_metering::pending(db, ctx).await;
    }
    let (meta, cipher) = if postgres {
        (
            "(e.metadata::jsonb)",
            "encode(v.pii_surrogate_vault_cipher,'hex')",
        )
    } else {
        ("e.metadata", "NULLIF(hex(v.pii_surrogate_vault_cipher),'')")
    };
    let sql = include_str!("agent_evidence.sql")
        .replace("{metadata}", meta)
        .replace("{cipher}", cipher);
    let run = if id.starts_with("evt_") {
        id.to_owned()
    } else {
        crate::licensing::SqliteEntitlementStore::deterministic_ulid("evt", id)
    };
    let args = vec![
        ctx.org_id.as_str().into(),
        ctx.tenant_id.as_str().into(),
        ctx.session_id.as_str().into(),
        ctx.actor_id.as_str().into(),
        id.into(),
        run.into(),
    ];
    let row = db.rows(&sql, args).await?.pop().ok_or_else(denied)?;
    let parse = |s: &String| serde_json::from_str::<Value>(s).map_err(failure);
    let event = match (row.get("metadata"), row.get("result")) {
        (Some(m), Some(r)) => json!({"metadata":parse(m)?,"result":parse(r)?}),
        _ => Value::Null,
    };
    let window = row
        .get("state")
        .map(|state| json!({"state":state,"evidence":row.get("usage_jcs"),"key":row.get("operation_key"),"fingerprint":row.get("request_fingerprint")}));
    Ok(QueryPage {
        data: json!({"currency":row["functional_currency"],"event":event,"sessionCipher":row.get("cipher"),"window":window}),
        next_cursor: None,
    })
}
/// Native adapter uses the same tenant and session predicates as PostgreSQL.
pub fn lookup(db: &Connection, ctx: &TenantCtx, id: &str) -> Result<QueryPage, ProblemDetails> {
    read(&mut Transaction(db), ctx, id, false)
        .now_or_never()
        .ok_or_else(denied)?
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
        super::assistant_metering::finish_report(&mut Transaction(db), ctx, e)
            .now_or_never()
            .ok_or_else(denied)??;
        db.execute(
            EVENT,
            params![org, id, e.tool, now, e.arguments, e.result, e.metadata],
        )
        .map_err(failure)?;
        e.receipt()
    })?
}
