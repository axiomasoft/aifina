//! Native index admission on the immediate writer.
use aifina_core::{ProblemDetails, TenantCtx};
pub use aifina_docs::adapters::studio_revision::*;
use aifina_studio::application::overlay_sandbox::{ActiveRevision, RevisionCommand};
use serde_json::Value;

/// Dispatch a revision through the immediate SQLite writer.
pub fn local_change(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    key: &str,
    v: &Value,
    sandbox: bool,
) -> Result<ActiveRevision, ProblemDetails> {
    use futures_util::FutureExt;
    authorize_write(ctx, sandbox, true)?;
    let cmd = RevisionCommand::parse(key, v, sandbox)?;
    let indexed=conn.prepare("EXPLAIN QUERY PLAN SELECT id FROM cst_record WHERE org_id=?1 AND is_sandbox=?2 AND entity_key=?3").map_err(super::db)?.query_map((ctx.org_id.as_str(),sandbox,&cmd.module_key),|r|r.get::<_,String>(3)).map_err(super::db)?.collect::<Result<Vec<_>,_>>().map_err(super::db)?.iter().any(|p|p.contains("(org_id=?"));
    change(
        &mut crate::adapters::tax::transaction::Transaction(conn),
        ctx,
        sandbox,
        &cmd,
        indexed,
    )
    .now_or_never()
    .ok_or_else(|| super::db("local revision yielded"))?
}
