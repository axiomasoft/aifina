//! SQLite helpers for offline onboarding and demo template inspection.

use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};
pub use rusqlite::Connection;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

fn db(e: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string()).with_status(500)
}

/// Reads the onboarding state row for the active `(tenant, org, actor)`.
pub fn read_state(conn: &Connection, ctx: &TenantCtx) -> Result<Value, ProblemDetails> {
    conn.query_row(
        "SELECT persona_id,branch,tax_confirmed_at,tax_confirmed_by,egrul_enrichment_pending,demo_dirty_ops_cnt FROM sys_onboarding_state WHERE tenant_id=?1 AND org_id=?2 AND actor_id=?3",
        (ctx.tenant_id.as_str(), ctx.org_id.as_str(), ctx.actor_id.as_str()),
        |r| {
            Ok(json!({
                "persona": r.get::<_, String>(0)?,
                "branch": r.get::<_, String>(1)?,
                "confirmedAt": r.get::<_, Option<i64>>(2)?,
                "confirmedBy": r.get::<_, Option<String>>(3)?,
                "pending": r.get::<_, bool>(4)?,
                "demoOps": r.get::<_, i64>(5)?,
            }))
        },
    )
    .optional()
    .map_err(|e| ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string()))
    .map(|opt| opt.unwrap_or_else(|| json!({})))
}

/// Reads company name, tax ID, and sample invoice minor amount from an embedded demo DB snapshot.
pub fn read_demo_company(
    template_bytes: &'static [u8],
) -> Result<(String, String, i64), ProblemDetails> {
    let mut template = Connection::open_in_memory().map_err(db)?;
    template
        .deserialize_bytes("main", template_bytes)
        .map_err(db)?;
    template
        .query_row("SELECT name,tax_id,invoice_minor FROM company", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(db)
}

/// Returns whether the organization in `ctx` was initialized on the `demo` branch.
pub fn is_demo(conn: &Connection, ctx: &TenantCtx) -> Result<bool, ProblemDetails> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sys_onboarding_state WHERE tenant_id=?1 AND org_id=?2 AND branch='demo')",
        (ctx.tenant_id.as_str(), ctx.org_id.as_str()),
        |r| r.get(0),
    )
    .map_err(db)
}

/// Persists the initial organization and onboarding state rows.
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors core_organization + sys_onboarding_state columns"
)]
pub fn insert_org_and_state(
    conn: &Connection,
    ctx: &TenantCtx,
    onboarding_id: &str,
    name: &str,
    jurisdiction: Option<&str>,
    currency: &str,
    settings: &str,
    persona: &str,
    branch: &str,
    sign: Option<&str>,
    enriched_pending: bool,
    now: i64,
) -> Result<(), ProblemDetails> {
    let org = ctx.org_id.as_str();
    let actor = ctx.actor_id.as_str();
    conn.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,?3,?4,?5,?6,'LEGAL_ENTITY',1,'ACTIVE',?7)",
        params![org, ctx.tenant_id.as_str(), now, name, jurisdiction, currency, settings],
    )
    .map_err(db)?;
    conn.execute(
        "INSERT INTO sys_onboarding_state(onboarding_id,tenant_id,org_id,actor_id,persona_id,branch,tax_confirmed_at,tax_confirmed_by,egrul_enrichment_pending) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![onboarding_id, ctx.tenant_id.as_str(), org, actor, persona, branch, sign.map(|_| now), sign, enriched_pending],
    )
    .map_err(db)?;
    Ok(())
}

/// Persists a baseline chart-of-accounts row and its initial version.
#[expect(
    clippy::too_many_arguments,
    reason = "flat SQLite insert helper for onboarding seed accounts"
)]
pub fn insert_account(
    conn: &Connection,
    org: &str,
    account_id: &str,
    version_id: &str,
    code: &str,
    kind: &str,
    currency: &str,
    now: i64,
) -> Result<(), ProblemDetails> {
    conn.execute(
        "INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,?3,?4,'SHARED',?5,?6,'2000-01-01')",
        params![org, account_id, now, code, kind, currency],
    )
    .map_err(db)?;
    conn.execute(
        "INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES(?1,?2,?3,?4,?5,'balance',?6,TRUE,'{}','/','2000-01-01',?3)",
        params![org, version_id, now, account_id, code, kind],
    )
    .map_err(db)?;
    Ok(())
}

/// Increments the demo dirty operation counter; returns the updated row count.
pub fn bump_demo_dirty_ops(conn: &Connection, ctx: &TenantCtx) -> Result<usize, ProblemDetails> {
    conn.execute(
        "UPDATE sys_onboarding_state SET demo_dirty_ops_cnt=demo_dirty_ops_cnt+1 WHERE tenant_id=?1 AND org_id=?2 AND branch='demo' AND actor_id=?3",
        (ctx.tenant_id.as_str(), ctx.org_id.as_str(), ctx.actor_id.as_str()),
    )
    .map_err(db)
}

/// Looks up the active account version ULID for `code`.
pub fn active_account_version(
    conn: &Connection,
    org: &str,
    code: Option<&str>,
) -> Result<PrefixedUlid, ProblemDetails> {
    let raw: String = conn
        .query_row(
            "SELECT id FROM fin_account_version WHERE org_id=?1 AND code=?2 AND superseded_by_id IS NULL",
            (org, code),
            |r| r.get(0),
        )
        .map_err(db)?;
    PrefixedUlid::parse(&raw).map_err(db)
}

/// Builds a preview JSON payload inside an ephemeral in-memory SQLite savepoint.
pub fn render_addon_preview_input(
    baseline_sql: &str,
    id: &str,
    fixture_jcs: &str,
    ir_bytes: &[u8],
) -> Result<String, String> {
    let mut db = Connection::open_in_memory().map_err(|e| e.to_string())?;
    db.execute_batch(baseline_sql).map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE preview(doc TEXT PRIMARY KEY, body TEXT NOT NULL, revision BLOB) STRICT",
    )
    .map_err(|e| e.to_string())?;
    db.execute("INSERT INTO preview VALUES(?1,?2,NULL)", [id, fixture_jcs])
        .map_err(|e| e.to_string())?;
    let tx = db.savepoint().map_err(|e| e.to_string())?;
    tx.query_row(
        "UPDATE preview SET revision=?2 WHERE doc=?1 RETURNING json_object(
            'title',json_extract(CAST(revision AS TEXT),'$.title'),
            'destination',json_extract(body,'$.destination'),
            'minor',json_extract(body,'$.total.minor'),
            'currency',json_extract(body,'$.total.currency'))",
        params![id, ir_bytes],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}
