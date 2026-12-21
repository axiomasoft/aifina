//! Offline setup and the closed, fixed-example demo. Uses the caller's receipt transaction.
use super::write_problem as db;
use aifina_core::{
    BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails, TenantCtx,
    canonicalize_jcs_string,
};
use aifina_store_sqlite::adapters::onboarding as store;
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
    store::read_demo_company(include_bytes!(
        "../../../../packs/ru/demo_gorizont_template.sqlite3mc"
    ))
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
pub(super) fn is_demo(conn: &store::Connection, ctx: &TenantCtx) -> Result<bool, ProblemDetails> {
    store::is_demo(conn, ctx)
}
pub(super) fn start(
    conn: &store::Connection,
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
    store::insert_org_and_state(
        conn,
        ctx,
        onboarding.as_str(),
        &name,
        cfg["jurisdiction"].as_str(),
        currency,
        &settings,
        persona,
        branch,
        sign,
        sign.is_some() && input["enriched"] != true,
        now,
    )?;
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
        store::insert_account(
            conn,
            org,
            account.as_str(),
            next("acv")?.as_str(),
            code,
            kind,
            currency,
            now,
        )?;
    }
    Ok(onboarding.to_string())
}
pub(super) fn invoice(
    conn: &store::Connection,
    ctx: &TenantCtx,
    key: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let cfg = profile()?;
    let (_, _, minor) = demo()?;
    let org = ctx.org_id.as_str();
    if store::bump_demo_dirty_ops(conn, ctx)? != 1 {
        return Err(invalid("demo only"));
    }
    let version =
        |role: &str| store::active_account_version(conn, org, cfg["accounts"][role].as_str());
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
