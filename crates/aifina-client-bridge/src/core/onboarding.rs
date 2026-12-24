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
}
