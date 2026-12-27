//! Offline setup and the closed, fixed-example demo. Uses the caller's receipt transaction.
use super::write_problem as db;
use aifina_core::{
    BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails, ProblemViolation, TenantCtx,
    canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_store_sqlite::adapters::onboarding as store;
use aifina_store_sqlite::rusqlite::OptionalExtension;
use serde_json::{Value, json};

pub(super) const START: &str = "onboarding.start";
pub(super) const INVOICE: &str = "onboarding.demo_invoice";
pub(super) const RESET: &str = "onboarding.demo_reset";
const DEMO_LABEL: &str = "ДЕМО-РЕЖИМ";
const NEXT_TASK_EMPTY_COMPANY: &str = "bank_statement_import";

fn invalid(reason: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.onboarding.invalid", reason).with_status(422)
}
fn demo_restricted(reason: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.onboarding.demo_restricted", reason)
        .with_status(403)
        .with_hint("Вернитесь в рабочую базу для выполнения внешних или рабочих операций.")
}
fn demo_collision(reason: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.onboarding.demo_scope_collision", reason)
        .with_status(409)
        .with_hint("Снимите демо с выдачи и вернитесь в прежнюю рабочую базу.")
}
fn demo_archived() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.onboarding.demo_archived",
        "demo context has been reset and archived",
    )
    .with_status(409)
    .with_hint("Создайте новое демо или вернитесь в рабочую базу.")
}
fn has_flag(
    conn: &store::Connection,
    sql: &str,
    params: impl aifina_store_sqlite::rusqlite::Params,
) -> Result<bool, ProblemDetails> {
    conn.query_row(sql, params, |r| r.get(0)).map_err(db)
}
fn org_is_demo_flag(
    conn: &store::Connection,
    org_id: &str,
) -> Result<Option<bool>, ProblemDetails> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT settings FROM core_organization WHERE id = ?1",
            [org_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|e| demo_collision(&format!("invalid organization settings JSON: {e}")))?;
    Ok(parsed.get("isDemo").and_then(Value::as_bool))
}
fn actor_demo_row(
    conn: &store::Connection,
    ctx: &TenantCtx,
) -> Result<Option<(String, i64, Option<i64>)>, ProblemDetails> {
    conn.query_row(
        "SELECT onboarding_id,demo_dirty_ops_cnt,demo_archived_at FROM sys_onboarding_state WHERE tenant_id=?1 AND org_id=?2 AND actor_id=?3 AND branch='demo'",
        (
            ctx.tenant_id.as_str(),
            ctx.org_id.as_str(),
            ctx.actor_id.as_str(),
        ),
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()
    .map_err(db)
}
fn entry_count(conn: &store::Connection, org_id: &str) -> Result<i64, ProblemDetails> {
    conn.query_row(
        "SELECT COUNT(DISTINCT posting_group_id) FROM fin_journal_entry WHERE org_id = ?1",
        [org_id],
        |r| r.get(0),
    )
    .map_err(db)
}
fn compute_regime_version(profile: &Value, pack: &Value) -> Result<String, ProblemDetails> {
    let source = json!({
        "currency": profile["currency"],
        "jurisdiction": profile["jurisdiction"],
        "presets": pack,
        "regimes": profile["regimes"],
    });
    let hex = jcs_sha256_hex(&source).map_err(db)?;
    Ok(format!("sha256:{hex}"))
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
    profile["regimeVersion"] = json!(compute_regime_version(&profile, &pack)?);
    profile["help"] = serde_json::from_str(include_str!(
        "../../../../packs/ru/screen_help_offline.json"
    ))
    .map_err(db)?;
    Ok(profile)
}
fn non_null_field<'a>(input: &'a Value, key: &str) -> Option<&'a Value> {
    input.get(key).filter(|v| !v.is_null())
}
fn company_draft(input: &Value, persona: &str, creation_key: &str, active_version: &str) -> Value {
    let mut draft = json!({
        "branch": "company",
        "persona": persona,
        "taxId": input["taxId"].as_str().unwrap_or_default(),
        "name": input["name"].as_str().map(str::trim).unwrap_or_default(),
        "regime": input["regime"].as_str().unwrap_or_default(),
        "regimeVersion": non_null_field(input, "regimeVersion").unwrap_or(&json!(active_version)),
        "creationKey": creation_key,
        "enriched": input["enriched"] == true,
    });
    if let Some(prev) = non_null_field(input, "previousRegime") {
        draft["previousRegime"] = prev.clone();
    }
    draft
}
#[expect(
    clippy::too_many_arguments,
    reason = "structured validation error with field violation and non-secret draft"
)]
fn company_error(
    status: u16,
    code: &str,
    reason: &str,
    field: &str,
    field_code: &str,
    action: &str,
    draft: Value,
    extra: Option<(&str, Value)>,
) -> ProblemDetails {
    let mut hint = json!({
        "action": action,
        "draft": draft,
        "reason": reason,
    });
    if let Some((k, v)) = extra {
        hint[k] = v;
    }
    let hint_jcs = canonicalize_jcs_string(&hint).unwrap_or_else(|_| reason.to_owned());
    ProblemDetails::from_code(code, reason)
        .with_status(status)
        .with_hint(hint_jcs)
        .with_violations(vec![ProblemViolation {
            field: field.to_owned(),
            code: field_code.to_owned(),
            message: reason.to_owned(),
        }])
}
fn company_already_exists(existing: &Value) -> ProblemDetails {
    let reason = "company onboarding already committed for this organization";
    let hint = canonicalize_jcs_string(&json!({
        "action": "open_existing",
        "existing": existing,
    }))
    .unwrap_or_else(|_| reason.to_owned());
    ProblemDetails::from_code("aifina.onboarding.already_exists", reason)
        .with_status(409)
        .with_hint(hint)
        .with_violations(vec![ProblemViolation {
            field: "/orgId".to_owned(),
            code: "already_exists".to_owned(),
            message: reason.to_owned(),
        }])
}
fn read_org_record(
    conn: &store::Connection,
    org_id: &str,
) -> Result<Option<(String, Value)>, ProblemDetails> {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT name, settings FROM core_organization WHERE id = ?1",
            [org_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db)?;
    let Some((name, raw_settings)) = row else {
        return Ok(None);
    };
    let settings: Value = serde_json::from_str(&raw_settings).map_err(db)?;
    Ok(Some((name, settings)))
}
struct OnboardingRow {
    onboarding_id: String,
    persona: String,
    branch: String,
    confirmed_at: Option<i64>,
    confirmed_by: Option<String>,
    pending: bool,
}
fn read_onboarding_row(
    conn: &store::Connection,
    ctx: &TenantCtx,
) -> Result<Option<OnboardingRow>, ProblemDetails> {
    conn.query_row(
        "SELECT onboarding_id,persona_id,branch,tax_confirmed_at,tax_confirmed_by,egrul_enrichment_pending FROM sys_onboarding_state WHERE tenant_id=?1 AND org_id=?2 AND actor_id=?3",
        (
            ctx.tenant_id.as_str(),
            ctx.org_id.as_str(),
            ctx.actor_id.as_str(),
        ),
        |r| {
            Ok(OnboardingRow {
                onboarding_id: r.get(0)?,
                persona: r.get(1)?,
                branch: r.get(2)?,
                confirmed_at: r.get(3)?,
                confirmed_by: r.get(4)?,
                pending: r.get(5)?,
            })
        },
    )
    .optional()
    .map_err(db)
}
#[expect(
    clippy::too_many_arguments,
    reason = "single snapshot builder shared by start receipt, already_exists hint, and read_state"
)]
fn company_snapshot(
    conn: &store::Connection,
    ctx: &TenantCtx,
    onboarding_id: &str,
    name: &str,
    settings: &Value,
    persona: &str,
    confirmed_at: Option<i64>,
    confirmed_by: Option<&str>,
    pending: bool,
    current_regime_version: &str,
) -> Result<Value, ProblemDetails> {
    let entries = entry_count(conn, ctx.org_id.as_str())?;
    let confirmed = settings
        .get("confirmed")
        .and_then(Value::as_bool)
        .unwrap_or(confirmed_at.is_some());
    let regime = settings.get("regime").cloned().unwrap_or(Value::Null);
    let confirmed_regime = settings
        .get("confirmedRegime")
        .cloned()
        .filter(|v| !v.is_null())
        .unwrap_or_else(|| {
            if confirmed_at.is_some() {
                regime.clone()
            } else {
                Value::Null
            }
        });
    let name_source = settings
        .get("nameSource")
        .and_then(Value::as_str)
        .unwrap_or("legacy_unknown");
    let regime_version = settings
        .get("regimeVersion")
        .cloned()
        .unwrap_or(Value::Null);
    let creation_key = settings.get("creationKey").cloned().unwrap_or(Value::Null);
    let next_task = if entries == 0 {
        json!(NEXT_TASK_EMPTY_COMPANY)
    } else {
        Value::Null
    };
    Ok(json!({
        "onboardingId": onboarding_id,
        "orgId": ctx.org_id.as_str(),
        "persona": persona,
        "branch": "company",
        "name": name,
        "nameSource": name_source,
        "taxId": settings.get("taxId").cloned().unwrap_or(Value::Null),
        "regime": regime,
        "regimeVersion": regime_version,
        "currentRegimeVersion": current_regime_version,
        "confirmed": confirmed,
        "confirmedRegime": confirmed_regime,
        "confirmedAt": confirmed_at,
        "confirmedBy": confirmed_by,
        "creationKey": creation_key,
        "pending": pending,
        "hasFinancialData": entries > 0,
        "entryCount": entries,
        "nextTask": next_task,
    }))
}
fn validate_company_start(
    input: &Value,
    cfg: &Value,
    persona: &str,
    creation_key: &str,
) -> Result<(String, String, String, &'static str, String), ProblemDetails> {
    let active_version = cfg["regimeVersion"]
        .as_str()
        .ok_or_else(|| invalid("missing regimeVersion"))?
        .to_owned();
    let draft = company_draft(input, persona, creation_key, &active_version);
    let tax_id = input["taxId"].as_str().unwrap_or_default();
    if !valid_id(tax_id, cfg) || tax_id.bytes().all(|c| c == b'0') {
        return Err(company_error(
            422,
            "aifina.onboarding.invalid",
            "taxId",
            "/taxId",
            "invalid_tax_id",
            "fix_field",
            draft,
            None,
        ));
    }
    let Some(regime) = input["regime"].as_str().filter(|r| {
        cfg["regimes"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(*r)))
    }) else {
        return Err(company_error(
            422,
            "aifina.onboarding.invalid",
            "tax regime is not allowed by active profile",
            "/regime",
            "invalid_regime",
            "select_regime",
            draft,
            Some(("expectedRegimeVersion", json!(active_version))),
        ));
    };
    if let Some(key_val) = non_null_field(input, "creationKey")
        && key_val.as_str() != Some(creation_key)
    {
        return Err(company_error(
            422,
            "aifina.onboarding.invalid",
            "creationKey does not match command Idempotency-Key",
            "/creationKey",
            "creation_key_mismatch",
            "keep_draft_and_retry",
            draft,
            None,
        ));
    }
    for version_field in ["regimeVersion", "confirmedRegimeVersion"] {
        if let Some(ver_val) = non_null_field(input, version_field)
            && ver_val.as_str() != Some(active_version.as_str())
        {
            return Err(company_error(
                409,
                "aifina.onboarding.regime_version_mismatch",
                "regime profile version changed; reconfirmation required",
                "/regimeVersion",
                "regime_version_mismatch",
                "reconfirm_regime",
                draft,
                Some(("expectedRegimeVersion", json!(active_version))),
            ));
        }
    }
    if input["confirmed"] != Value::Bool(true) {
        return Err(company_error(
            422,
            "aifina.onboarding.invalid",
            "tax confirmation required",
            "/confirmed",
            "tax_confirmation_required",
            "reconfirm_regime",
            draft,
            Some(("expectedRegimeVersion", json!(active_version))),
        ));
    }
    let confirmed_regime_val = non_null_field(input, "confirmedRegime");
    if let Some(cr) = confirmed_regime_val
        && cr.as_str() != Some(regime)
    {
        return Err(company_error(
            422,
            "aifina.onboarding.invalid",
            "regime changed since last confirmation; confirm new regime",
            "/regime",
            "regime_confirmation_mismatch",
            "reconfirm_regime",
            draft,
            Some(("expectedRegimeVersion", json!(active_version))),
        ));
    }
    let previous_differs =
        non_null_field(input, "previousRegime").is_some_and(|prev| prev.as_str() != Some(regime));
    let regime_changed_flag = non_null_field(input, "regimeChanged") == Some(&Value::Bool(true));
    if (previous_differs || regime_changed_flag)
        && confirmed_regime_val.and_then(Value::as_str) != Some(regime)
    {
        return Err(company_error(
            422,
            "aifina.onboarding.invalid",
            "regime change requires explicit confirmation of the new regime",
            "/confirmed",
            "regime_reconfirmation_required",
            "reconfirm_regime",
            draft,
            Some(("expectedRegimeVersion", json!(active_version))),
        ));
    }
    let (name, name_source) = match input["name"]
        .as_str()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        Some(manual) => (manual.to_owned(), "manual"),
        None => (tax_id.to_owned(), "tax_id_fallback"),
    };
    Ok((
        name,
        tax_id.to_owned(),
        regime.to_owned(),
        name_source,
        active_version,
    ))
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
    let has_demo_for_org = store::is_demo(conn, ctx)?;
    let org_flag = org_is_demo_flag(conn, ctx.org_id.as_str())?;
    let has_any_non_demo = has_flag(
        conn,
        "SELECT EXISTS(SELECT 1 FROM sys_onboarding_state WHERE branch <> 'demo')",
        [],
    )?;
    let has_any_demo = has_flag(
        conn,
        "SELECT EXISTS(SELECT 1 FROM sys_onboarding_state WHERE branch = 'demo')",
        [],
    )?;
    if has_demo_for_org {
        if org_flag == Some(false) {
            return Err(demo_collision(
                "organization settings conflict with demo branch",
            ));
        }
        if has_any_non_demo {
            return Err(demo_collision(
                "demo state shares database with real organization state",
            ));
        }
        if has_flag(
            conn,
            "SELECT EXISTS(SELECT 1 FROM core_organization WHERE id <> ?1)",
            [ctx.org_id.as_str()],
        )? {
            return Err(demo_collision(
                "demo database contains another organization",
            ));
        }
        Ok(true)
    } else {
        if org_flag == Some(true) {
            return Err(demo_collision(
                "organization marked isDemo without demo onboarding state",
            ));
        }
        if has_any_demo {
            return Err(demo_collision(
                "working context shares database with demo onboarding state",
            ));
        }
        Ok(false)
    }
}
pub(crate) fn read_state(
    conn: &store::Connection,
    ctx: &TenantCtx,
) -> Result<Value, ProblemDetails> {
    let demo = is_demo(conn, ctx)?;
    let mut state = store::read_state(conn, ctx)?;
    if demo {
        let Some((onboarding_id, demo_ops, archived_at)) = actor_demo_row(conn, ctx)? else {
            return Err(demo_restricted("demo context belongs to another actor"));
        };
        let entries = entry_count(conn, ctx.org_id.as_str())?;
        state["onboardingId"] = json!(onboarding_id);
        state["isDemo"] = json!(true);
        state["demoLabel"] = json!(DEMO_LABEL);
        state["demoOps"] = json!(demo_ops);
        state["demoArchived"] = json!(archived_at.is_some());
        state["demoArchivedAt"] = json!(archived_at);
        state["externalActionsAllowed"] = json!(false);
        state["demoEntryCount"] = json!(entries);
    } else if state["branch"].as_str() == Some("company")
        && let Some(row) = read_onboarding_row(conn, ctx)?
        && let Some((org_name, settings)) = read_org_record(conn, ctx.org_id.as_str())?
    {
        let current_regime_version = profile()?["regimeVersion"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let snapshot = company_snapshot(
            conn,
            ctx,
            &row.onboarding_id,
            &org_name,
            &settings,
            &row.persona,
            row.confirmed_at,
            row.confirmed_by.as_deref(),
            row.pending,
            &current_regime_version,
        )?;
        if let (Some(base), Some(extra)) = (state.as_object_mut(), snapshot.as_object()) {
            for (k, v) in extra {
                base.insert(k.clone(), v.clone());
            }
        }
    }
    Ok(state)
}
pub(super) fn start(
    conn: &store::Connection,
    ctx: &TenantCtx,
    input: &Value,
    creation_key: &str,
    now: i64,
) -> Result<(String, Option<Value>), ProblemDetails> {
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
    let has_any_non_demo = has_flag(
        conn,
        "SELECT EXISTS(SELECT 1 FROM sys_onboarding_state WHERE branch <> 'demo')",
        [],
    )?;
    let has_any_demo = has_flag(
        conn,
        "SELECT EXISTS(SELECT 1 FROM sys_onboarding_state WHERE branch = 'demo')",
        [],
    )?;
    let has_any_org = has_flag(conn, "SELECT EXISTS(SELECT 1 FROM core_organization)", [])?;
    if branch == "demo" && (has_any_non_demo || has_any_org) {
        return Err(demo_collision(
            "cannot start demo inside a database with existing organizations",
        ));
    }
    if branch != "demo" && has_any_demo {
        return Err(demo_restricted(
            "cannot start non-demo organization inside demo database",
        ));
    }
    let mut sign = None;
    let mut company_meta: Option<(String, &'static str, String)> = None;
    let (name, id) = match branch {
        "demo" => {
            let (name, id, _) = demo()?;
            (name, id)
        }
        "migration" => ("Migration".to_owned(), String::new()),
        "company" => {
            if let Some(existing) = read_onboarding_row(conn, ctx)?
                && existing.branch == "company"
                && let Some((existing_name, existing_settings)) = read_org_record(conn, org)?
            {
                let active_ver = cfg["regimeVersion"].as_str().unwrap_or_default();
                let snapshot = company_snapshot(
                    conn,
                    ctx,
                    &existing.onboarding_id,
                    &existing_name,
                    &existing_settings,
                    &existing.persona,
                    existing.confirmed_at,
                    existing.confirmed_by.as_deref(),
                    existing.pending,
                    active_ver,
                )?;
                return Err(company_already_exists(&snapshot));
            }
            if let Some((existing_name, existing_settings)) = read_org_record(conn, org)? {
                return Err(company_already_exists(&json!({
                    "orgId": org,
                    "name": existing_name,
                    "taxId": existing_settings.get("taxId").cloned().unwrap_or(Value::Null),
                    "regime": existing_settings.get("regime").cloned().unwrap_or(Value::Null),
                    "regimeVersion": existing_settings.get("regimeVersion").cloned().unwrap_or(Value::Null),
                    "creationKey": existing_settings.get("creationKey").cloned().unwrap_or(Value::Null),
                })));
            }
            let (name, tax_id, regime, name_source, active_version) =
                validate_company_start(input, &cfg, persona, creation_key)?;
            sign = Some(actor);
            company_meta = Some((regime, name_source, active_version));
            (name, tax_id)
        }
        _ => return Err(invalid("unknown branch")),
    };
    let next = |prefix| PrefixedUlid::generate(prefix).map_err(db);
    let onboarding = next("onb")?;
    let currency = cfg["currency"]
        .as_str()
        .ok_or_else(|| invalid("currency"))?;
    let settings_value = if let Some((ref regime, name_source, ref regime_version)) = company_meta {
        json!({
            "taxId": id,
            "regime": regime,
            "regimeVersion": regime_version,
            "confirmed": true,
            "confirmedRegime": regime,
            "confirmedAt": now,
            "confirmedBy": actor,
            "creationKey": creation_key,
            "nameSource": name_source,
            "accounts": cfg["accounts"],
            "isDemo": false,
        })
    } else {
        json!({
            "taxId": id,
            "regime": input["regime"],
            "accounts": cfg["accounts"],
            "isDemo": branch == "demo",
        })
    };
    let settings = canonicalize_jcs_string(&settings_value).map_err(db)?;
    let enriched_pending = sign.is_some() && input["enriched"] != true;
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
        enriched_pending,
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
    let result = if let Some((_, _, ref regime_version)) = company_meta {
        Some(company_snapshot(
            conn,
            ctx,
            onboarding.as_str(),
            &name,
            &settings_value,
            persona,
            Some(now),
            Some(actor),
            enriched_pending,
            regime_version,
        )?)
    } else {
        None
    };
    Ok((onboarding.to_string(), result))
}
pub(super) fn invoice(
    conn: &store::Connection,
    ctx: &TenantCtx,
    key: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    if !is_demo(conn, ctx)? {
        return Err(demo_restricted("demo only"));
    }
    let Some((_, _, archived_at)) = actor_demo_row(conn, ctx)? else {
        return Err(demo_restricted("demo context belongs to another actor"));
    };
    if archived_at.is_some() {
        return Err(demo_archived());
    }
    let cfg = profile()?;
    let (_, _, minor) = demo()?;
    let org = ctx.org_id.as_str();
    if store::bump_demo_dirty_ops(conn, ctx)? != 1 {
        return Err(demo_restricted("demo only"));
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
pub(super) fn reset(
    conn: &store::Connection,
    ctx: &TenantCtx,
    now: i64,
) -> Result<(String, Value), ProblemDetails> {
    if !is_demo(conn, ctx)? {
        return Err(demo_restricted("demo reset requires demo context"));
    }
    let Some((onboarding_id, _, archived_at)) = actor_demo_row(conn, ctx)? else {
        return Err(demo_restricted("demo context belongs to another actor"));
    };
    let effective_archived_at = if let Some(at) = archived_at {
        at
    } else {
        conn.execute(
            "UPDATE sys_onboarding_state SET demo_dirty_ops_cnt=0,demo_archived_at=?4 WHERE tenant_id=?1 AND org_id=?2 AND actor_id=?3 AND branch='demo' AND demo_archived_at IS NULL",
            (
                ctx.tenant_id.as_str(),
                ctx.org_id.as_str(),
                ctx.actor_id.as_str(),
                now,
            ),
        )
        .map_err(db)?;
        now
    };
    let entries = entry_count(conn, ctx.org_id.as_str())?;
    Ok((
        onboarding_id.clone(),
        json!({
            "onboardingId": onboarding_id,
            "isDemo": true,
            "demoLabel": DEMO_LABEL,
            "demoArchived": true,
            "demoArchivedAt": effective_archived_at,
            "demoOps": 0,
            "demoEntryCount": entries,
            "externalActionsAllowed": false,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_authz::{PersonaId, ability_catalog::ABILITY_CATALOG};
    use serde_json::json;

    const LEGACY_WORKSPACE: [&str; 5] = [
        "Alt+P — сменить роль",
        "Alt+I — подробности",
        "Alt+A — помощник",
        "Alt+D — плотность таблицы",
        "Shift+R — исправить документ",
    ];
    const SUPPORTED_HELP_VERSION: u64 = 1;
    const SAFE_FALLBACK_CONTACT: &str = "Обратитесь к администратору организации или в службу поддержки (контакт и хранение согласует владелец поддержки до отправки).";

    fn read_legacy_workspace(help: &Value) -> Result<Vec<String>, &'static str> {
        let items = help
            .get("workspace")
            .and_then(Value::as_array)
            .ok_or("missing workspace array")?;
        items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(ToOwned::to_owned)
                    .ok_or("non-string workspace item")
            })
            .collect()
    }

    fn fallback_response(reason: &'static str, workspace: Vec<String>) -> Value {
        json!({
            "isFallback": true,
            "reason": reason,
            "workspace": workspace,
            "text": "Сочетания клавиш (в том числе Shift+R / «К») не срабатывают внутри полей поиска, имени и причины. Локальная база доступна без сети. Не повторяйте прерванную запись вручную — сначала проверьте статус.",
            "contact": SAFE_FALLBACK_CONTACT,
            "command": Value::Null,
        })
    }

    fn resolve_help_v1(
        help: &Value,
        locale: &str,
        screen_id: &str,
        role: &str,
        state: &str,
        field: Option<&str>,
        confirmed_failure: bool,
    ) -> Value {
        let Some(obj) = help.as_object() else {
            return fallback_response("malformed_pack", Vec::new());
        };
        let workspace = read_legacy_workspace(help).unwrap_or_default();
        let Some(version_val) = obj.get("helpVersion") else {
            return fallback_response("legacy_unversioned", workspace);
        };
        if version_val.as_u64() != Some(SUPPORTED_HELP_VERSION)
            || obj.get("schemaVersion").and_then(Value::as_str) != Some("aifina.help/v1")
        {
            return fallback_response("unsupported_version", Vec::new());
        }
        let effective_state = if state == "field_error" && !confirmed_failure {
            "unknown_outcome"
        } else {
            state
        };
        let Some(entries) = obj.get("entries").and_then(Value::as_array) else {
            return fallback_response("malformed_pack", workspace);
        };

        let mut best: Option<(u8, &Value)> = None;
        for entry in entries {
            let entry_locale = entry["locale"].as_str().unwrap_or_default();
            let entry_screen = entry["screenId"].as_str().unwrap_or_default();
            let entry_role = entry["role"].as_str().unwrap_or_default();
            let entry_state = entry["state"].as_str().unwrap_or_default();
            let entry_field = entry["field"].as_str();

            if entry_locale != locale || entry_state != effective_state {
                continue;
            }
            if entry_screen != screen_id && entry_screen != "*" {
                continue;
            }
            if entry_role != role && entry_role != "*" {
                continue;
            }
            if let Some(req_field) = entry_field
                && field != Some(req_field)
            {
                continue;
            }
            let score = u8::from(entry_screen == screen_id) * 2
                + u8::from(entry_role == role) * 4
                + u8::from(entry_field.is_some());
            if best.is_none_or(|(best_score, _)| score > best_score) {
                best = Some((score, entry));
            }
        }

        if let Some((_, entry)) = best {
            let mut out = entry.clone();
            out["isFallback"] = json!(false);
            out["workspace"] = json!(workspace);
            out
        } else {
            fallback_response("no_matching_entry", workspace)
        }
    }

    #[test]
    fn offline_help_pack_preserves_legacy_workspace_and_reads_bidirectionally() {
        let profile = profile().expect("profile should load embedded help pack");
        let help = &profile["help"];

        // 1. Legacy consumer reads new v1 pack identically.
        let legacy_lines = read_legacy_workspace(help).expect("legacy workspace must parse");
        assert_eq!(legacy_lines, LEGACY_WORKSPACE);

        // 2. Pack metadata declares offline & model-free static operation.
        assert_eq!(help["schemaVersion"], "aifina.help/v1");
        assert_eq!(help["helpVersion"], 1);
        assert_eq!(help["locale"], "ru");
        assert_eq!(help["requiresNetwork"], false);
        assert_eq!(help["requiresModel"], false);
        assert_eq!(help["dataInterpolation"], false);

        // 3. Support request allow/deny policy matches access spec.
        assert_eq!(help["supportRequest"]["previewBeforeCopy"], true);
        assert_eq!(help["supportRequest"]["autoSend"], false);
        assert_eq!(help["supportRequest"]["supportOwnerApprovalRequired"], true);
        assert_eq!(
            help["supportRequest"]["allowedFields"],
            json!(["code", "phase", "version", "errorClass"])
        );
        assert_eq!(
            help["supportRequest"]["forbiddenFields"],
            json!([
                "queryText",
                "requisites",
                "amounts",
                "documents",
                "names",
                "correspondence",
                "tokens",
                "parameterizedUrls"
            ])
        );

        // 4. New v1 consumer reads legacy unversioned pack safely.
        let legacy_only = json!({ "workspace": LEGACY_WORKSPACE });
        let from_legacy = resolve_help_v1(
            &legacy_only,
            "ru",
            "studio.owner_cockpit",
            "owner",
            "empty",
            None,
            false,
        );
        assert_eq!(from_legacy["isFallback"], true);
        assert_eq!(from_legacy["reason"], "legacy_unversioned");
        assert_eq!(from_legacy["workspace"], json!(LEGACY_WORKSPACE));
        assert!(from_legacy["command"].is_null());
        assert_eq!(from_legacy["contact"], SAFE_FALLBACK_CONTACT);
    }

    #[test]
    fn offline_help_pack_covers_required_states_roles_and_negative_fallbacks() {
        let help = &profile().expect("profile should load")["help"];

        let pre_menu = resolve_help_v1(help, "ru", "app.launch_gate", "", "pre_menu", None, false);
        assert_eq!(pre_menu["id"], "pre_menu.general");
        assert!(pre_menu["command"].is_null());
        assert_eq!(pre_menu["returnTo"]["screenId"], "app.launch_gate");

        let owner_empty = resolve_help_v1(
            help,
            "ru",
            "studio.owner_cockpit",
            "owner",
            "empty",
            None,
            false,
        );
        assert_eq!(owner_empty["id"], "empty.owner.statement");
        assert!(owner_empty["command"].is_null());
        assert!(
            owner_empty["missingRouteReason"]
                .as_str()
                .is_some_and(|s| s.contains("bank.statement.import_match"))
        );

        let chief_line2 = resolve_help_v1(
            help,
            "ru",
            "studio.chief_workbench",
            "chief_accountant",
            "field_error",
            Some("lines[1].warehouseId"),
            true,
        );
        assert_eq!(
            chief_line2["id"],
            "field_error.chief_accountant.line2_warehouse"
        );
        assert_eq!(
            chief_line2["text"],
            "Выберите склад для второй строки. Проведение не выполнено."
        );
        assert_eq!(
            chief_line2["returnTo"]["targetField"],
            "lines[1].warehouseId"
        );

        // Unconfirmed failure on line 2 MUST route to unknown_outcome, not field_error.
        let unconfirmed_line2 = resolve_help_v1(
            help,
            "ru",
            "studio.chief_workbench",
            "chief_accountant",
            "field_error",
            Some("lines[1].warehouseId"),
            false,
        );
        assert_eq!(unconfirmed_line2["id"], "unknown_outcome.any");
        assert_eq!(unconfirmed_line2["statusLabel"], "Узнать результат");
        assert!(unconfirmed_line2["command"].is_null());
        assert!(
            unconfirmed_line2["missingRouteReason"]
                .as_str()
                .is_some_and(|s| s.contains("cmd_receipt") && s.contains("DocumentId"))
        );

        let primary_line2 = resolve_help_v1(
            help,
            "ru",
            "studio.chief_workbench",
            "primary_accountant",
            "field_error",
            Some("lines[1].warehouseId"),
            true,
        );
        assert_eq!(
            primary_line2["id"],
            "field_error.primary_accountant.line2_warehouse"
        );

        let preview = resolve_help_v1(
            help,
            "ru",
            "studio.journal",
            "chief_accountant",
            "ready",
            None,
            false,
        );
        assert_eq!(preview["id"], "ready.chief_accountant.correction_preview");
        assert_eq!(preview["command"]["readOnly"], true);
        assert_eq!(preview["command"]["requiresConfirmation"], false);

        let forbidden = resolve_help_v1(
            help,
            "ru",
            "studio.journal",
            "external_auditor",
            "forbidden",
            None,
            false,
        );
        assert_eq!(forbidden["id"], "forbidden.any");
        assert!(forbidden["command"].is_null());

        // Unknown role on role-specific empty screen must not receive another role's guidance.
        let unknown_role = resolve_help_v1(
            help,
            "ru",
            "studio.owner_cockpit",
            "mystery_role",
            "empty",
            None,
            false,
        );
        assert_eq!(unknown_role["isFallback"], true);
        assert_eq!(unknown_role["reason"], "no_matching_entry");
        assert!(unknown_role["command"].is_null());

        // Unknown/future version rejects untrusted entries and returns only generic help + contact.
        let future_pack = json!({
            "workspace": LEGACY_WORKSPACE,
            "schemaVersion": "aifina.help/v2",
            "helpVersion": 2,
            "entries": [{
                "id": "leaked",
                "locale": "ru",
                "screenId": "*",
                "role": "*",
                "state": "empty",
                "text": "СЕКРЕТНЫЕ_ДАННЫЕ_КОМПАНИИ"
            }]
        });
        let rejected = resolve_help_v1(
            &future_pack,
            "ru",
            "studio.owner_cockpit",
            "owner",
            "empty",
            None,
            false,
        );
        assert_eq!(rejected["isFallback"], true);
        assert_eq!(rejected["reason"], "unsupported_version");
        assert_eq!(rejected["workspace"], json!([]));
        assert!(rejected["command"].is_null());
        assert_eq!(rejected["contact"], SAFE_FALLBACK_CONTACT);
        assert!(!rejected.to_string().contains("СЕКРЕТНЫЕ_ДАННЫЕ_КОМПАНИИ"));

        // Non-object / malformed packs fall back safely without panicking.
        let malformed = resolve_help_v1(
            &json!([]),
            "ru",
            "app.launch_gate",
            "",
            "pre_menu",
            None,
            false,
        );
        assert_eq!(malformed["isFallback"], true);
        assert_eq!(malformed["reason"], "malformed_pack");
    }

    #[test]
    fn offline_help_pack_contains_no_tenant_or_document_data_and_uses_valid_abilities() {
        let raw = include_str!("../../../../packs/ru/screen_help_offline.json");
        let parsed: Value = serde_json::from_str(raw).expect("valid JSON");

        for forbidden in [
            "Горизонт",
            "Кедр",
            "Порт",
            "Север",
            "Маяк",
            "184",
            "34050",
            "120000",
            "http://",
            "https://",
            "@",
            "{{",
            "${",
            "?",
        ] {
            assert!(
                !raw.contains(forbidden),
                "help pack must not contain `{forbidden}`"
            );
        }
        // Reject long digit runs that could be INN/OGRN/account numbers.
        assert!(
            !raw.split(|c: char| !c.is_ascii_digit())
                .any(|run| run.len() >= 6),
            "help pack must not contain long numeric identifiers or amounts"
        );

        let catalog_keys: std::collections::BTreeSet<&str> =
            ABILITY_CATALOG.iter().map(|spec| spec.key).collect();
        let owner_keys = PersonaId::Owner.spec().ability_mask.to_sorted_keys();
        let chief_keys = PersonaId::ChiefAccountant
            .spec()
            .ability_mask
            .to_sorted_keys();
        assert!(!owner_keys.contains(&"bank.statement.import_match"));
        assert!(chief_keys.contains(&"ledger.entry.reverse"));
        assert!(chief_keys.contains(&"doc.primary.post"));

        for entry in parsed["entries"].as_array().expect("entries array") {
            if let Some(right) = entry["requiredRight"].as_str() {
                assert!(
                    catalog_keys.contains(right),
                    "unknown requiredRight `{right}`"
                );
            }
        }
    }

    async fn read_onboarding_state(
        core: &crate::api::AifinaLocalCore,
    ) -> Result<Value, crate::api::ProblemDetailsDto> {
        let raw = core
            .engine
            .read_metadata("onboarding.state".into(), "{}")
            .await?;
        Ok(serde_json::from_str(&raw).expect("valid onboarding.state JSON"))
    }

    async fn read_osv_rows(core: &crate::api::AifinaLocalCore) -> Result<Value, String> {
        let filters = canonicalize_jcs_string(&json!({
            "bookCode": "MGMT",
            "currency": "RUB",
            "period": {"start": "2026-03-01", "end": "2026-03-31"}
        }))
        .map_err(|e| e.to_string())?;
        let raw = core
            .engine
            .read_metadata("reports.osv".into(), &filters)
            .await
            .map_err(|e| e.to_string())?;
        let val: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        Ok(val["rows"].clone())
    }

    async fn count_sql(
        core: &crate::api::AifinaLocalCore,
        sql: &'static str,
        org: &str,
    ) -> Result<i64, Box<dyn std::error::Error>> {
        let tx = core.engine.host.begin_immediate_write().await?;
        let count: i64 = tx.conn()?.query_row(sql, [org], |r| r.get(0))?;
        drop(tx);
        Ok(count)
    }

    #[tokio::test]
    async fn demo_lifecycle_isolates_creation_read_external_reject_and_reset()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::core::journal_host::{envelope, initialize};
        use aifina_core::{ActorId, CommandReceiptId};
        use aifina_ports::CommandEnvelope;
        use aifina_testkit::document_scenario::Call;

        // 1. Working installation setup with one real working entry.
        let (_w_root, _w_db, _w_seal, work_org, work_init) = initialize().await?;
        let work_start = crate::api::dispatch_command(
            &work_init.core,
            envelope(
                &work_org,
                Call::new(
                    START,
                    "work-start-000001",
                    json!({
                        "branch": "company",
                        "persona": "owner",
                        "taxId": "7707083893",
                        "name": "Рабочая фирма",
                        "regime": "ОСНО",
                        "confirmed": true
                    }),
                ),
            )?,
        )
        .await
        .map_err(|e| e.to_string())?;
        assert!(work_start.aggregate_id.starts_with("onb_"));

        let work_ctx = work_init
            .core
            .engine
            .local_tenant_context(CommandReceiptId::generate())?;
        let work_amount = Money::new(500_000, CurrencyCode::parse("RUB")?)?;
        let work_tx = work_init.core.engine.host.begin_immediate_write().await?;
        let (work_rec, work_inc) = {
            let conn = work_tx.conn()?;
            let cfg = profile()?;
            (
                store::active_account_version(
                    conn,
                    work_org.as_str(),
                    cfg["accounts"]["receivable"].as_str(),
                )?,
                store::active_account_version(
                    conn,
                    work_org.as_str(),
                    cfg["accounts"]["income"].as_str(),
                )?,
            )
        };
        let work_posting = aifina_migration::opening::group(
            BusinessDate::parse("2026-03-06")?,
            &work_rec,
            &work_inc,
            work_amount,
            work_amount,
        )?;
        aifina_store_sqlite::adapters::journal::dispatch(
            work_tx.conn()?,
            &work_ctx,
            "ledger.post_manual_memo",
            &serde_json::to_value(work_posting)?,
            "work-real-entry-1",
            jiff::Timestamp::now().as_millisecond(),
        )?;
        work_tx.commit()?;

        let work_state_before = read_onboarding_state(&work_init.core)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(work_state_before["branch"], "company");
        assert!(work_state_before.get("isDemo").is_none());
        let work_entries_before = count_sql(
            &work_init.core,
            "SELECT COUNT(DISTINCT posting_group_id) FROM fin_journal_entry WHERE org_id = ?1",
            work_org.as_str(),
        )
        .await?;
        assert_eq!(work_entries_before, 1);
        let work_osv_before = read_osv_rows(&work_init.core).await?;

        // Working DB rejects demo-only commands and starting demo inside working DB.
        for (cmd_key, expected_status, expected_code) in [
            (INVOICE, 403, "aifina.onboarding.demo_restricted"),
            (RESET, 403, "aifina.onboarding.demo_restricted"),
        ] {
            let err = crate::api::dispatch_command(
                &work_init.core,
                envelope(
                    &work_org,
                    Call::new(cmd_key, "work-demo-cmd-001", json!({})),
                )?,
            )
            .await
            .expect_err("working DB must reject demo commands");
            assert_eq!(err.status, expected_status);
            assert_eq!(err.code, expected_code);
        }
        let start_demo_err = crate::api::dispatch_command(
            &work_init.core,
            envelope(
                &work_org,
                Call::new(
                    START,
                    "work-demo-start-1",
                    json!({"branch": "demo", "persona": "owner"}),
                ),
            )?,
        )
        .await
        .expect_err("working DB must reject demo start collision");
        assert_eq!(start_demo_err.status, 409);
        assert_eq!(
            start_demo_err.code,
            "aifina.onboarding.demo_scope_collision"
        );

        // 2. Open isolated demo DB, create invoice, replay, check read markers and external rejects.
        let (_d_root, _d_db, _d_seal, demo_org, demo_init) = initialize().await?;
        let demo_start = crate::api::dispatch_command(
            &demo_init.core,
            envelope(
                &demo_org,
                Call::new(
                    START,
                    "demo-start-000001",
                    json!({"branch": "demo", "persona": "owner"}),
                ),
            )?,
        )
        .await
        .map_err(|e| e.to_string())?;
        assert!(demo_start.aggregate_id.starts_with("onb_"));

        let initial_demo_state = read_onboarding_state(&demo_init.core)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(initial_demo_state["branch"], "demo");
        assert_eq!(initial_demo_state["isDemo"], true);
        assert_eq!(initial_demo_state["demoLabel"], DEMO_LABEL);
        assert_eq!(initial_demo_state["demoArchived"], false);
        assert_eq!(initial_demo_state["externalActionsAllowed"], false);
        assert_eq!(initial_demo_state["demoOps"], 0);
        assert_eq!(initial_demo_state["demoEntryCount"], 0);

        let inv_first = crate::api::dispatch_command(
            &demo_init.core,
            envelope(
                &demo_org,
                Call::new(INVOICE, "demo-invoice-key-1", json!({})),
            )?,
        )
        .await
        .map_err(|e| e.to_string())?;
        let inv_replay = crate::api::dispatch_command(
            &demo_init.core,
            envelope(
                &demo_org,
                Call::new(INVOICE, "demo-invoice-key-1", json!({})),
            )?,
        )
        .await
        .map_err(|e| e.to_string())?;
        assert!(inv_replay.idempotency_replayed);
        assert_eq!(inv_first.cmd_receipt_id, inv_replay.cmd_receipt_id);

        let state_after_inv = read_onboarding_state(&demo_init.core)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(state_after_inv["demoLabel"], DEMO_LABEL);
        assert_eq!(state_after_inv["demoOps"], 1);
        assert_eq!(state_after_inv["demoEntryCount"], 1);
        let demo_osv = read_osv_rows(&demo_init.core).await?;
        assert_eq!(demo_osv.as_array().map(Vec::len), Some(2));

        // External actions rejected before dispatch / outbox.
        for (cmd_key, body, expected_code) in [
            (
                "bank.push_payment_order_draft",
                json!({}),
                "aifina.auth.ai_execution_forbidden",
            ),
            (
                "ledger.post_manual_memo",
                json!({}),
                "aifina.onboarding.demo_restricted",
            ),
            (
                START,
                json!({"branch": "company", "persona": "owner", "taxId": "7707083893", "regime": "ОСНО", "confirmed": true}),
                "aifina.onboarding.demo_restricted",
            ),
        ] {
            let err = crate::api::dispatch_command(
                &demo_init.core,
                envelope(
                    &demo_org,
                    Call::new(cmd_key, &format!("demo-block-{cmd_key}"), body),
                )?,
            )
            .await
            .expect_err("demo must reject external or real-org command");
            assert_eq!(err.status, 403);
            assert_eq!(err.code, expected_code);
        }

        // Another actor inside same demo org cannot read, post invoice, or reset.
        let mut other_actor = demo_init
            .core
            .engine
            .local_tenant_context(CommandReceiptId::generate())?;
        other_actor.actor_id = ActorId::generate();
        let demo_tx = demo_init.core.engine.host.begin_immediate_write().await?;
        assert!(is_demo(demo_tx.conn()?, &other_actor)?);
        assert_eq!(
            read_state(demo_tx.conn()?, &other_actor)
                .unwrap_err()
                .status,
            403
        );
        assert_eq!(
            invoice(
                demo_tx.conn()?,
                &other_actor,
                "other-actor-inv-1",
                1_700_000_000_000
            )
            .unwrap_err()
            .status,
            403
        );
        assert_eq!(
            reset(demo_tx.conn()?, &other_actor, 1_700_000_000_000)
                .unwrap_err()
                .status,
            403
        );
        drop(demo_tx);

        // Zero non-local outbox rows, exactly one demo journal entry.
        let external_outbox = count_sql(
            &demo_init.core,
            "SELECT COUNT(*) FROM sync_outbox WHERE org_id = ?1 AND policy <> 'LOCAL_AUTHORITY'",
            demo_org.as_str(),
        )
        .await?;
        assert_eq!(external_outbox, 0);
        assert_eq!(
            count_sql(
                &demo_init.core,
                "SELECT COUNT(DISTINCT posting_group_id) FROM fin_journal_entry WHERE org_id = ?1",
                demo_org.as_str(),
            )
            .await?,
            1
        );

        // 3. Reset demo, verify replay idempotency, verify further invoices are blocked.
        let demo_ctx = demo_init
            .core
            .engine
            .local_tenant_context(CommandReceiptId::generate())?;
        let reset_first = demo_init
            .core
            .engine
            .command_bus
            .dispatch(
                &demo_ctx,
                CommandEnvelope {
                    command_key: RESET.into(),
                    idempotency_key: "demo-reset-key-1".into(),
                    payload: json!({}),
                },
            )
            .await?;
        let reset_data = &reset_first.data;
        assert_eq!(reset_data["isDemo"], true);
        assert_eq!(reset_data["demoLabel"], DEMO_LABEL);
        assert_eq!(reset_data["demoArchived"], true);
        assert_eq!(reset_data["demoOps"], 0);
        assert_eq!(reset_data["externalActionsAllowed"], false);
        let archived_at = reset_data["demoArchivedAt"]
            .as_i64()
            .expect("archived timestamp");
        assert!(archived_at > 0);

        let reset_replay = demo_init
            .core
            .engine
            .command_bus
            .dispatch(
                &demo_init
                    .core
                    .engine
                    .local_tenant_context(CommandReceiptId::generate())?,
                CommandEnvelope {
                    command_key: RESET.into(),
                    idempotency_key: "demo-reset-key-1".into(),
                    payload: json!({}),
                },
            )
            .await?;
        assert!(reset_replay.idempotency_replayed);
        assert_eq!(reset_first.cmd_receipt_id, reset_replay.cmd_receipt_id);
        assert_eq!(reset_replay.data["demoArchived"], true);
        assert_eq!(reset_replay.data["demoArchivedAt"], archived_at);

        let reset_repeat = demo_init
            .core
            .engine
            .command_bus
            .dispatch(
                &demo_init
                    .core
                    .engine
                    .local_tenant_context(CommandReceiptId::generate())?,
                CommandEnvelope {
                    command_key: RESET.into(),
                    idempotency_key: "demo-reset-key-2".into(),
                    payload: json!({}),
                },
            )
            .await?;
        assert_eq!(reset_repeat.data["demoArchivedAt"], archived_at);

        let state_after_reset = read_onboarding_state(&demo_init.core)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(state_after_reset["demoArchived"], true);
        assert_eq!(state_after_reset["demoOps"], 0);

        let inv_after_reset = demo_init
            .core
            .engine
            .command_bus
            .dispatch(
                &demo_init
                    .core
                    .engine
                    .local_tenant_context(CommandReceiptId::generate())?,
                CommandEnvelope {
                    command_key: INVOICE.into(),
                    idempotency_key: "demo-invoice-key-2".into(),
                    payload: json!({}),
                },
            )
            .await
            .expect_err("archived demo must reject new invoice");
        assert_eq!(inv_after_reset.status, 409);
        assert_eq!(inv_after_reset.code, "aifina.onboarding.demo_archived");
        assert_eq!(
            count_sql(
                &demo_init.core,
                "SELECT COUNT(DISTINCT posting_group_id) FROM fin_journal_entry WHERE org_id = ?1",
                demo_org.as_str(),
            )
            .await?,
            1
        );

        // 4. Working DB pointer, onboarding state, document count, and balances remain identical.
        assert_eq!(work_init.core.engine.org_id, work_org);
        assert_eq!(
            read_onboarding_state(&work_init.core)
                .await
                .map_err(|e| e.to_string())?,
            work_state_before
        );
        assert_eq!(
            count_sql(
                &work_init.core,
                "SELECT COUNT(DISTINCT posting_group_id) FROM fin_journal_entry WHERE org_id = ?1",
                work_org.as_str(),
            )
            .await?,
            work_entries_before
        );
        assert_eq!(read_osv_rows(&work_init.core).await?, work_osv_before);

        crate::api::shutdown_graceful(&demo_init.core, 5000).await?;
        crate::api::shutdown_graceful(&work_init.core, 5000).await?;
        Ok(())
    }

    #[tokio::test]
    async fn demo_scope_collision_withdraws_demo_on_real_data_crossing()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::core::journal_host::{envelope, initialize};
        use aifina_core::{CommandReceiptId, OrgId};
        use aifina_testkit::document_scenario::Call;

        let (_root, _db, _seal, demo_org, init) = initialize().await?;
        crate::api::dispatch_command(
            &init.core,
            envelope(
                &demo_org,
                Call::new(
                    START,
                    "collision-demo-start",
                    json!({"branch": "demo", "persona": "owner"}),
                ),
            )?,
        )
        .await
        .map_err(|e| e.to_string())?;
        let ctx = init
            .core
            .engine
            .local_tenant_context(CommandReceiptId::generate())?;

        // Case 1: organization settings explicitly contradict demo branch.
        let tx = init.core.engine.host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "UPDATE core_organization SET settings = '{\"isDemo\":false}' WHERE id = ?1",
            [demo_org.as_str()],
        )?;
        tx.commit()?;
        let read_err = read_onboarding_state(&init.core)
            .await
            .expect_err("collision must withdraw demo read");
        assert_eq!(read_err.status, 409);
        assert_eq!(read_err.code, "aifina.onboarding.demo_scope_collision");
        let inv_err = crate::api::dispatch_command(
            &init.core,
            envelope(&demo_org, Call::new(INVOICE, "collision-inv-1", json!({})))?,
        )
        .await
        .expect_err("collision must block demo invoice");
        assert_eq!(inv_err.status, 409);
        assert_eq!(inv_err.code, "aifina.onboarding.demo_scope_collision");
        let reset_err = crate::api::dispatch_command(
            &init.core,
            envelope(&demo_org, Call::new(RESET, "collision-reset-1", json!({})))?,
        )
        .await
        .expect_err("collision must block demo reset");
        assert_eq!(reset_err.status, 409);
        assert_eq!(reset_err.code, "aifina.onboarding.demo_scope_collision");
        let ext_err = crate::api::dispatch_command(
            &init.core,
            envelope(
                &demo_org,
                Call::new("ledger.post_manual_memo", "collision-ext-1", json!({})),
            )?,
        )
        .await
        .expect_err("collision must block external writes too");
        assert_eq!(ext_err.status, 409);
        assert_eq!(ext_err.code, "aifina.onboarding.demo_scope_collision");

        // Case 2: restore settings, inject second real organization into same DB.
        let tx = init.core.engine.host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "UPDATE core_organization SET settings = '{\"isDemo\":true}' WHERE id = ?1",
            [demo_org.as_str()],
        )?;
        let real_org = OrgId::generate();
        tx.conn()?.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Real Co','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{\"isDemo\":false}')",
            [real_org.as_str(), ctx.tenant_id.as_str()],
        )?;
        assert_eq!(
            is_demo(tx.conn()?, &ctx).unwrap_err().code,
            "aifina.onboarding.demo_scope_collision"
        );
        assert_eq!(
            read_state(tx.conn()?, &ctx).unwrap_err().code,
            "aifina.onboarding.demo_scope_collision"
        );
        drop(tx);

        // Case 3: working DB whose settings contradict non-demo branch.
        let (_wr, _wdb, _ws, work_org, work_init) = initialize().await?;
        crate::api::dispatch_command(
            &work_init.core,
            envelope(
                &work_org,
                Call::new(
                    START,
                    "collision-work-start",
                    json!({
                        "branch": "company",
                        "persona": "owner",
                        "taxId": "7707083893",
                        "name": "Real",
                        "regime": "ОСНО",
                        "confirmed": true
                    }),
                ),
            )?,
        )
        .await
        .map_err(|e| e.to_string())?;
        let wtx = work_init.core.engine.host.begin_immediate_write().await?;
        wtx.conn()?.execute(
            "UPDATE core_organization SET settings = '{\"isDemo\":true}' WHERE id = ?1",
            [work_org.as_str()],
        )?;
        wtx.commit()?;
        let work_err = read_onboarding_state(&work_init.core)
            .await
            .expect_err("contradictory working org settings must fail closed");
        assert_eq!(work_err.status, 409);
        assert_eq!(work_err.code, "aifina.onboarding.demo_scope_collision");

        crate::api::shutdown_graceful(&init.core, 5000).await?;
        crate::api::shutdown_graceful(&work_init.core, 5000).await?;
        Ok(())
    }

    #[test]
    fn regime_version_is_deterministic_and_changes_on_profile_update()
    -> Result<(), Box<dyn std::error::Error>> {
        let cfg = profile()?;
        let ver = cfg["regimeVersion"].as_str().expect("regimeVersion string");
        assert!(ver.starts_with("sha256:") && ver.len() == 71);
        let cfg_again = profile()?;
        assert_eq!(cfg_again["regimeVersion"], ver);

        let pack: Value = serde_json::from_str(include_str!(
            "../../../../packs/ru/atcp/onboarding_presets.json"
        ))?;
        let base = compute_regime_version(&cfg, &pack)?;
        assert_eq!(base, ver);

        let mut modified_cfg = cfg.clone();
        modified_cfg["regimes"]
            .as_array_mut()
            .expect("regimes array")
            .push(json!("TEST_NEW"));
        assert_ne!(compute_regime_version(&modified_cfg, &pack)?, base);

        let mut modified_pack = pack.clone();
        modified_pack[0]["name"] = json!("Updated preset");
        assert_ne!(compute_regime_version(&cfg, &modified_pack)?, base);
        Ok(())
    }

    #[tokio::test]
    async fn company_onboarding_requires_bound_reconfirmation_and_recovers_f13()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::api::{KeystoreUnlockCredential, KeystoreUnlockKind};
        use crate::core::journal_host::initialize;
        use aifina_core::CommandReceiptId;
        use aifina_ports::CommandEnvelope;

        let (_root, db_dir, seal_dir, org, init) = initialize().await?;
        let cfg = profile()?;
        let active_ver = cfg["regimeVersion"]
            .as_str()
            .expect("regimeVersion")
            .to_owned();
        let make_ctx = |core: &crate::api::AifinaLocalCore| {
            core.engine
                .local_tenant_context(CommandReceiptId::generate())
        };
        async fn dispatch_raw(
            core: &crate::api::AifinaLocalCore,
            key: &str,
            payload: Value,
        ) -> Result<aifina_ports::CommandReceipt, crate::api::ProblemDetailsDto> {
            let ctx = core
                .engine
                .local_tenant_context(CommandReceiptId::generate())?;
            core.engine
                .command_bus
                .dispatch(
                    &ctx,
                    CommandEnvelope {
                        command_key: START.into(),
                        idempotency_key: key.to_owned(),
                        payload,
                    },
                )
                .await
                .map_err(crate::core::problem_from_core)
        }

        // 1. Negative transitions before any write: 0 rows created, field + draft returned.
        let invalid_cases = vec![
            (
                "invalid-tax-id-0001",
                json!({"branch":"company","persona":"owner","taxId":"0000000000","name":"ООО Маяк","regime":"УСН","confirmed":true}),
                422,
                "aifina.onboarding.invalid",
                "/taxId",
            ),
            (
                "invalid-regime-0001",
                json!({"branch":"company","persona":"owner","taxId":"7707083893","name":"ООО Маяк","regime":"НЕСУЩЕСТВУЕТ","confirmed":true}),
                422,
                "aifina.onboarding.invalid",
                "/regime",
            ),
            (
                "unconfirmed-0000001",
                json!({"branch":"company","persona":"owner","taxId":"7707083893","name":"ООО Маяк","regime":"ОСНО","regimeVersion":active_ver,"confirmed":false}),
                422,
                "aifina.onboarding.invalid",
                "/confirmed",
            ),
            (
                "stale-confirmed-reg",
                json!({"branch":"company","persona":"owner","taxId":"7707083893","name":"ООО Маяк","regime":"УСН","confirmedRegime":"ОСНО","regimeVersion":active_ver,"confirmed":true}),
                422,
                "aifina.onboarding.invalid",
                "/regime",
            ),
            (
                "prev-regime-no-conf",
                json!({"branch":"company","persona":"owner","taxId":"7707083893","name":"ООО Маяк","regime":"УСН","previousRegime":"ОСНО","regimeVersion":active_ver,"confirmed":true}),
                422,
                "aifina.onboarding.invalid",
                "/confirmed",
            ),
            (
                "regime-changed-flag",
                json!({"branch":"company","persona":"owner","taxId":"7707083893","name":"ООО Маяк","regime":"УСН","regimeChanged":true,"regimeVersion":active_ver,"confirmed":true}),
                422,
                "aifina.onboarding.invalid",
                "/confirmed",
            ),
            (
                "stale-regime-ver-01",
                json!({"branch":"company","persona":"owner","taxId":"7707083893","name":"ООО Маяк","regime":"УСН","regimeVersion":"sha256:0000000000000000000000000000000000000000000000000000000000000000","confirmedRegime":"УСН","confirmed":true}),
                409,
                "aifina.onboarding.regime_version_mismatch",
                "/regimeVersion",
            ),
            (
                "stale-conf-ver-0001",
                json!({"branch":"company","persona":"owner","taxId":"7707083893","name":"ООО Маяк","regime":"УСН","regimeVersion":active_ver,"confirmedRegime":"УСН","confirmedRegimeVersion":"sha256:1111111111111111111111111111111111111111111111111111111111111111","confirmed":true}),
                409,
                "aifina.onboarding.regime_version_mismatch",
                "/regimeVersion",
            ),
            (
                "creation-key-mism-1",
                json!({"branch":"company","persona":"owner","taxId":"7707083893","name":"ООО Маяк","regime":"УСН","regimeVersion":active_ver,"confirmedRegime":"УСН","creationKey":"other-creation-key-1","confirmed":true}),
                422,
                "aifina.onboarding.invalid",
                "/creationKey",
            ),
        ];

        for (key, payload, expected_status, expected_code, expected_field) in invalid_cases {
            let err = dispatch_raw(&init.core, key, payload.clone())
                .await
                .expect_err("invalid onboarding confirmation must be rejected");
            assert_eq!(err.status, expected_status, "key={key}");
            assert_eq!(err.code, expected_code, "key={key}");
            assert!(
                err.field_errors
                    .iter()
                    .any(|fe| fe.field_pointer == expected_field),
                "key={key} missing field_pointer {expected_field}: {:?}",
                err.field_errors
            );
            let hint: Value = serde_json::from_str(err.hint.as_deref().expect("draft hint JSON"))?;
            assert_eq!(hint["draft"]["name"], "ООО Маяк", "key={key}");
            assert_eq!(hint["draft"]["taxId"], payload["taxId"], "key={key}");
            assert_eq!(hint["draft"]["creationKey"], key, "key={key}");
            if expected_status == 409 {
                assert_eq!(hint["expectedRegimeVersion"], active_ver, "key={key}");
            }
        }
        for sql in [
            "SELECT COUNT(*) FROM core_organization WHERE id = ?1",
            "SELECT COUNT(*) FROM sys_onboarding_state WHERE org_id = ?1",
            "SELECT COUNT(*) FROM fin_account WHERE org_id = ?1",
            "SELECT COUNT(*) FROM local_cmd_receipt WHERE org_id = ?1 AND command_type = 'onboarding.start'",
        ] {
            assert_eq!(count_sql(&init.core, sql, org.as_str()).await?, 0);
        }

        // 2. Abort BEFORE commit: transaction writes succeed internally, then drop without commit.
        let creation_key = "f13-company-create-01";
        let final_payload = json!({
            "branch": "company",
            "persona": "chief_accountant",
            "taxId": "7707083893",
            "name": "ООО Маяк",
            "regime": "УСН",
            "previousRegime": "ОСНО",
            "regimeVersion": active_ver,
            "confirmedRegime": "УСН",
            "confirmedRegimeVersion": active_ver,
            "creationKey": creation_key,
            "confirmed": true
        });
        {
            let ctx = make_ctx(&init.core)?;
            let tx = init.core.engine.host.begin_immediate_write().await?;
            let (in_tx_onb, in_tx_snap) = start(
                tx.conn()?,
                &ctx,
                &final_payload,
                creation_key,
                1_767_000_000_000,
            )?;
            assert!(in_tx_onb.starts_with("onb_"));
            assert_eq!(in_tx_snap.expect("company snapshot")["regime"], "УСН");
            let in_tx_count: i64 = tx.conn()?.query_row(
                "SELECT COUNT(*) FROM core_organization WHERE id = ?1",
                [org.as_str()],
                |r| r.get(0),
            )?;
            assert_eq!(in_tx_count, 1);
            drop(tx); // simulated crash before COMMIT
        }
        for sql in [
            "SELECT COUNT(*) FROM core_organization WHERE id = ?1",
            "SELECT COUNT(*) FROM sys_onboarding_state WHERE org_id = ?1",
            "SELECT COUNT(*) FROM fin_account WHERE org_id = ?1",
            "SELECT COUNT(*) FROM local_cmd_receipt WHERE org_id = ?1 AND command_type = 'onboarding.start'",
        ] {
            assert_eq!(count_sql(&init.core, sql, org.as_str()).await?, 0);
        }

        // 3. Reconfirm new regime and commit with the same creationKey.
        let actor = make_ctx(&init.core)?.actor_id.to_string();
        let first = dispatch_raw(&init.core, creation_key, final_payload.clone())
            .await
            .map_err(|e| e.to_string())?;
        assert!(!first.idempotency_replayed);
        assert_eq!(first.data["name"], "ООО Маяк");
        assert_eq!(first.data["nameSource"], "manual");
        assert_eq!(first.data["taxId"], "7707083893");
        assert_eq!(first.data["regime"], "УСН");
        assert_eq!(first.data["regimeVersion"], active_ver);
        assert_eq!(first.data["confirmed"], true);
        assert_eq!(first.data["confirmedRegime"], "УСН");
        assert_eq!(first.data["confirmedBy"], actor);
        assert!(first.data["confirmedAt"].as_i64().unwrap_or(0) > 0);
        assert_eq!(first.data["creationKey"], creation_key);
        assert_eq!(first.data["hasFinancialData"], false);
        assert_eq!(first.data["entryCount"], 0);
        assert_eq!(first.data["nextTask"], NEXT_TASK_EMPTY_COMPANY);

        // 4. Simulated crash AFTER commit: shutdown and reopen DB from disk, then replay.
        crate::api::shutdown_graceful(&init.core, 5000).await?;
        let reopened = crate::api::open_local_core(
            db_dir,
            org.to_string(),
            "in_memory_test".into(),
            KeystoreUnlockCredential {
                kind: KeystoreUnlockKind::MasterPassword,
                password: Some("StoreTesting#2026!".into()),
                mnemonic_24_words: None,
                new_master_password: None,
                rebind_os_vault: false,
            },
            seal_dir,
        )
        .await
        .map_err(|e| e.to_string())?;

        let replay = dispatch_raw(&reopened, creation_key, final_payload.clone())
            .await
            .map_err(|e| e.to_string())?;
        assert!(replay.idempotency_replayed);
        assert_eq!(replay.cmd_receipt_id, first.cmd_receipt_id);
        assert_eq!(replay.data, first.data);

        // Same creationKey with changed regime fails with 409 payload mismatch.
        let mut changed_payload = final_payload.clone();
        changed_payload["regime"] = json!("ОСНО");
        changed_payload["confirmedRegime"] = json!("ОСНО");
        let mismatch = dispatch_raw(&reopened, creation_key, changed_payload)
            .await
            .expect_err("same key with changed regime must conflict");
        assert_eq!(mismatch.status, 409);
        assert_eq!(mismatch.code, "aifina.idempotency.payload_mismatch");

        // Different creationKey after commit returns 409 already_exists with saved company snapshot.
        let dup_err = dispatch_raw(&reopened, "f13-company-create-02", final_payload)
            .await
            .expect_err("duplicate creation with new key must not insert second company");
        assert_eq!(dup_err.status, 409);
        assert_eq!(dup_err.code, "aifina.onboarding.already_exists");
        let dup_hint: Value =
            serde_json::from_str(dup_err.hint.as_deref().expect("existing hint"))?;
        assert_eq!(dup_hint["action"], "open_existing");
        assert_eq!(dup_hint["existing"]["name"], "ООО Маяк");
        assert_eq!(dup_hint["existing"]["regime"], "УСН");
        assert_eq!(dup_hint["existing"]["regimeVersion"], active_ver);
        assert_eq!(dup_hint["existing"]["creationKey"], creation_key);

        // Verify exact row counts and re-read onboarding state on empty financial database.
        assert_eq!(
            count_sql(
                &reopened,
                "SELECT COUNT(*) FROM core_organization WHERE id = ?1",
                org.as_str()
            )
            .await?,
            1
        );
        assert_eq!(
            count_sql(
                &reopened,
                "SELECT COUNT(*) FROM sys_onboarding_state WHERE org_id = ?1",
                org.as_str()
            )
            .await?,
            1
        );
        assert_eq!(
            count_sql(
                &reopened,
                "SELECT COUNT(*) FROM fin_account WHERE org_id = ?1",
                org.as_str()
            )
            .await?,
            5
        );
        assert_eq!(
            count_sql(
                &reopened,
                "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id = ?1",
                org.as_str()
            )
            .await?,
            0
        );
        assert_eq!(
            count_sql(
                &reopened,
                "SELECT COUNT(*) FROM local_cmd_receipt WHERE org_id = ?1 AND command_type = 'onboarding.start'",
                org.as_str()
            )
            .await?,
            1
        );

        let state = read_onboarding_state(&reopened)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(state["branch"], "company");
        assert_eq!(state["persona"], "chief_accountant");
        assert_eq!(state["name"], "ООО Маяк");
        assert_eq!(state["nameSource"], "manual");
        assert_eq!(state["taxId"], "7707083893");
        assert_eq!(state["regime"], "УСН");
        assert_eq!(state["regimeVersion"], active_ver);
        assert_eq!(state["currentRegimeVersion"], active_ver);
        assert_eq!(state["confirmed"], true);
        assert_eq!(state["confirmedRegime"], "УСН");
        assert_eq!(state["confirmedBy"], actor);
        assert_eq!(state["confirmedAt"], first.data["confirmedAt"]);
        assert_eq!(state["creationKey"], creation_key);
        assert_eq!(state["hasFinancialData"], false);
        assert_eq!(state["entryCount"], 0);
        assert_eq!(state["nextTask"], NEXT_TASK_EMPTY_COMPANY);

        crate::api::shutdown_graceful(&reopened, 5000).await?;
        Ok(())
    }

    #[tokio::test]
    async fn company_onboarding_keeps_legacy_caller_and_rollback_read_compatibility()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::core::journal_host::{envelope, initialize};
        use aifina_testkit::document_scenario::Call;

        let (_root, _db, _seal, org, init) = initialize().await?;
        let active_ver = profile()?["regimeVersion"]
            .as_str()
            .expect("regimeVersion")
            .to_owned();

        // Legacy caller omits name, regimeVersion, confirmedRegime, and creationKey.
        let legacy_env = envelope(
            &org,
            Call::new(
                START,
                "legacy-start-key-0001",
                json!({
                    "branch": "company",
                    "persona": "owner",
                    "taxId": "7707083893",
                    "regime": "ОСНО",
                    "confirmed": true
                }),
            ),
        )?;
        let expected_key = legacy_env.idempotency_key.clone();
        let receipt = crate::api::dispatch_command(&init.core, legacy_env)
            .await
            .map_err(|e| e.to_string())?;
        assert!(receipt.aggregate_id.starts_with("onb_"));

        let state = read_onboarding_state(&init.core)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(state["name"], "7707083893");
        assert_eq!(state["nameSource"], "tax_id_fallback");
        assert_eq!(state["regime"], "ОСНО");
        assert_eq!(state["regimeVersion"], active_ver);
        assert_eq!(state["creationKey"], expected_key);
        assert_eq!(state["confirmed"], true);
        assert_eq!(state["hasFinancialData"], false);
        assert_eq!(state["nextTask"], NEXT_TASK_EMPTY_COMPANY);

        // Simulate pre-A12b stored settings JSON (without new optional fields).
        let tx = init.core.engine.host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "UPDATE core_organization SET settings = ?1 WHERE id = ?2",
            [
                r#"{"accounts":{"cash":"51"},"isDemo":false,"regime":"ОСНО","taxId":"7707083893"}"#,
                org.as_str(),
            ],
        )?;
        tx.commit()?;
        let legacy_read = read_onboarding_state(&init.core)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(legacy_read["regime"], "ОСНО");
        assert_eq!(legacy_read["confirmed"], true);
        assert_eq!(legacy_read["confirmedRegime"], "ОСНО");
        assert_eq!(legacy_read["nameSource"], "legacy_unknown");
        assert!(legacy_read["regimeVersion"].is_null());
        assert!(legacy_read["creationKey"].is_null());
        assert_eq!(legacy_read["currentRegimeVersion"], active_ver);
        assert_eq!(legacy_read["hasFinancialData"], false);
        assert_eq!(legacy_read["nextTask"], NEXT_TASK_EMPTY_COMPANY);

        crate::api::shutdown_graceful(&init.core, 5000).await?;
        Ok(())
    }
}
