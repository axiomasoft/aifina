//! Offline setup and the closed, fixed-example demo. Uses the caller's receipt transaction.
use super::write_problem as db;
use aifina_core::{
    BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails, TenantCtx,
    canonicalize_jcs_string,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

pub(super) const START: &str = "onboarding.start";
pub(super) const INVOICE: &str = "onboarding.demo_invoice";
fn invalid(reason: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.onboarding.invalid", reason).with_status(422)
}
pub(super) fn profile() -> Result<Value, ProblemDetails> {
    let pack: Value = serde_json::from_str(include_str!(
        "../../../../packs/ru/atcp/onboarding_presets.json"
    ))
    .map_err(db)?;
    let mut profile: Value =
        serde_json::from_str(include_str!("../../../../packs/ru/desktop_onboarding.json"))
            .map_err(db)?;
    profile["currency"] = pack[0]["currency"].clone();
    profile["help"] = serde_json::from_str(include_str!(
        "../../../../packs/ru/screen_help_offline.json"
    ))
    .map_err(db)?;
    Ok(profile)
}
fn demo() -> Result<(String, String, i64), ProblemDetails> {
    let mut template = Connection::open_in_memory().map_err(db)?;
    template
        .deserialize_bytes(
            "main",
            include_bytes!("../../../../packs/ru/demo_gorizont_template.sqlite3mc"),
        )
        .map_err(db)?;
    template
        .query_row("SELECT name,tax_id,invoice_minor FROM company", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(db)
}
fn valid_id(id: &str, profile: &Value) -> bool {
    let Some(checks) = profile["checks"][id.len().to_string()].as_array() else {
        return false;
    };
    id.bytes().all(|c| c.is_ascii_digit())
        && checks.iter().all(|weights| {
            let Some(row) = weights.as_array() else {
                return false;
            };
            let sum: u64 = row
                .iter()
                .zip(id.bytes())
                .map(|(w, c)| w.as_u64().unwrap_or_default() * u64::from(c - b'0'))
                .sum();
            id.as_bytes()
                .get(row.len())
                .is_some_and(|c| u64::from(*c - b'0') == sum % 11 % 10)
        })
}
pub(super) fn is_demo(conn: &Connection, ctx: &TenantCtx) -> Result<bool, ProblemDetails> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM sys_onboarding_state WHERE tenant_id=?1 AND org_id=?2 AND branch='demo')",
        (ctx.tenant_id.as_str(),ctx.org_id.as_str()),|r|r.get(0)).map_err(db)
}
pub(super) fn start(
    conn: &Connection,
    ctx: &TenantCtx,
    input: &Value,
    now: i64,
) -> Result<String, ProblemDetails> {
    let cfg = profile()?;
    let org = ctx.org_id.as_str();
    let actor = ctx.actor_id.as_str();
    let branch = input["branch"].as_str().ok_or_else(|| invalid("branch"))?;
    let persona = input["persona"]
        .as_str()
        .ok_or_else(|| invalid("persona"))?;
    if !matches!(persona, "owner" | "chief_accountant") {
        return Err(invalid("unsupported standalone role"));
    }
    let mut sign = None;
    let (name, id) = match branch {
        "demo" => {
            let (name, id, _) = demo()?;
            (name, id)
        }
        "migration" => ("Migration".to_owned(), String::new()),
        "company" => {
            let id = input["taxId"].as_str().unwrap_or_default();
            if !valid_id(id, &cfg) || id.bytes().all(|c| c == b'0') {
                return Err(invalid("taxId"));
            }
            if input["confirmed"] != true
                || !cfg["regimes"]
                    .as_array()
                    .is_some_and(|items| items.contains(&input["regime"]))
            {
                return Err(invalid("tax confirmation required"));
            }
            sign = Some(actor);
            (
                input["name"]
                    .as_str()
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or(id)
                    .to_owned(),
                id.to_owned(),
            )
        }
        _ => return Err(invalid("unknown branch")),
    };
    let next = |prefix| PrefixedUlid::generate(prefix).map_err(db);
    let onboarding = next("onb")?;
    let currency = cfg["currency"]
        .as_str()
        .ok_or_else(|| invalid("currency"))?;
    let settings=canonicalize_jcs_string(&json!({"taxId":id,"regime":input["regime"],"accounts":cfg["accounts"],"isDemo":branch=="demo"})).map_err(db)?;
    conn.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,?3,?4,?5,?6,'LEGAL_ENTITY',1,'ACTIVE',?7)",params![org,ctx.tenant_id.as_str(),now,name,cfg["jurisdiction"].as_str(),currency,settings]).map_err(db)?;
    conn.execute("INSERT INTO sys_onboarding_state(onboarding_id,tenant_id,org_id,actor_id,persona_id,branch,tax_confirmed_at,tax_confirmed_by,egrul_enrichment_pending) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![onboarding.as_str(),ctx.tenant_id.as_str(),org,actor,persona,branch,sign.map(|_|now),sign,sign.is_some() && input["enriched"]!=true]).map_err(db)?;
    for (role, kind) in [
        ("cash", "active"),
        ("receivable", "active_passive"),
        ("income", "active_passive"),
        ("MigrationSuspense", "suspense"),
        ("bridge", "suspense"),
    ] {
        let code = cfg["accounts"][role]
            .as_str()
            .ok_or_else(|| invalid("missing chart role"))?;
        let account = next("acc")?;
        conn.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,?3,?4,'SHARED',?5,?6,'2000-01-01')",params![org,account.as_str(),now,code,kind,currency]).map_err(db)?;
        conn.execute("INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES(?1,?2,?3,?4,?5,'balance',?6,TRUE,'{}','/','2000-01-01',?3)",params![org,next("acv")?.as_str(),now,account.as_str(),code,kind]).map_err(db)?;
    }
    Ok(onboarding.to_string())
}
pub(super) fn invoice(
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let cfg = profile()?;
    let (_, _, minor) = demo()?;
    let org = ctx.org_id.as_str();
    if conn.execute("UPDATE sys_onboarding_state SET demo_dirty_ops_cnt=demo_dirty_ops_cnt+1 WHERE tenant_id=?1 AND org_id=?2 AND branch='demo' AND actor_id=?3",(ctx.tenant_id.as_str(),org,ctx.actor_id.as_str())).map_err(db)?!=1 {return Err(invalid("demo only"))}
    let version = |role: &str| {
        let raw:String=conn.query_row("SELECT id FROM fin_account_version WHERE org_id=?1 AND code=?2 AND superseded_by_id IS NULL",(org,cfg["accounts"][role].as_str()),|r|r.get(0)).map_err(db)?;
        PrefixedUlid::parse(&raw).map_err(db)
    };
    let amount = Money::new(
        minor,
        CurrencyCode::parse(cfg["currency"].as_str().unwrap_or_default()).map_err(db)?,
    )
    .map_err(db)?;
    let posting = aifina_migration::opening::group(
        BusinessDate::parse("2026-03-06").map_err(db)?,
        &version("receivable")?,
        &version("income")?,
        amount,
        amount,
    )?;
    let payload = serde_json::to_value(posting).map_err(db)?;
    let receipt = aifina_store_sqlite::adapters::journal::dispatch(
        conn,
        ctx,
        "ledger.post_manual_memo",
        &payload,
        key,
        now,
    )?;
    Ok(aifina_migration::opening::posted_entry(receipt)?.to_string())
}
