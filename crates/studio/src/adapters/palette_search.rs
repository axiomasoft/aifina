//! AiFina `aifina.search/v1` palette command catalog layered over
//! [`erp_sdk_studio::adapters::palette_search`].

use crate::adapters::persona::destination;
use aifina_authz::PersonaId;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::SemanticQuery;

pub use erp_sdk_studio::adapters::palette_search::{
    CommandDescriptor, PaletteSearchConfig, PaletteSearchSession, SearchHostState,
    SearchItemKind, SearchItemV1, SearchRequestV1, SearchResponseV1, SearchScopeV1, SearchTicket,
    resolve_search_v1_with_config,
};

/// Wire contract identifier agreed in `L76a`.
pub const SEARCH_SCHEMA_V1: &str = "aifina.search/v1";
/// Registered `SemanticQuery` view key for primary-document targets (`L76b`).
pub const TARGETS_VIEW_KEY: &str = "docs.workbench.targets";
const DOC_ABILITY: &str = "doc.primary.read";

fn cmd(
    target: (&str, &str, &str, &str),
    key: &str,
    label: &str,
    required_abilities: &[&str],
    synonyms: &[&str],
) -> CommandDescriptor {
    let (role, route_key, screen_id, action_id) = target;
    CommandDescriptor {
        key: key.to_owned(),
        label: label.to_owned(),
        version: 1,
        role: role.to_owned(),
        route_key: route_key.to_owned(),
        screen_id: screen_id.to_owned(),
        action_id: action_id.to_owned(),
        required_abilities: required_abilities.iter().map(|s| (*s).to_owned()).collect(),
        synonyms: synonyms.iter().map(|s| (*s).to_owned()).collect(),
        module_id: None,
        module_version: None,
    }
}

/// Canonical built-in command catalog aligned with `routes.tsv` and `L76a`.
/// Explicitly separates the two `roles` pairs (`org_admin` and `instance_admin`)
/// and binds `"оборотка"` to read-only OSV inspection (never executes report generation).
#[must_use]
pub fn builtin_commands() -> Vec<CommandDescriptor> {
    vec![
        cmd(
            ("owner", "cockpit", "aifina.owner.cockpit", "open_risk"),
            "cmd_owner_cockpit",
            "Сводка собственника",
            &["treasury.calendar.read", "report.mgmt.read"],
            &["обзор", "риск", "сводка", "cockpit"],
        ),
        cmd(
            ("chief_accountant", "reports", "analytics.osv_rsbu", "open"),
            "cmd_open_osv_rsbu",
            "Оборотно-сальдовая ведомость (РСБУ)",
            &["report.statutory.read", "ledger.entry.read"],
            &[
                "оборотка",
                "осв",
                "оборотно-сальдовая",
                "trial_balance",
                "отчеты",
            ],
        ),
        cmd(
            (
                "chief_accountant",
                "primary_docs",
                "aifina.chief_accountant.primary_docs",
                "new_receipt",
            ),
            "cmd_chief_primary_docs",
            "Первичные документы",
            &["doc.primary.read", "doc.primary.draft"],
            &["первичка", "упд", "поставка", "поступление", "primary_docs"],
        ),
        cmd(
            (
                "primary_accountant",
                "primary_docs",
                "aifina.primary_accountant.primary_docs",
                "new_receipt",
            ),
            "cmd_primary_docs_new_receipt",
            "Создать поступление",
            &["doc.primary.read", "doc.primary.draft"],
            &[
                "первичка",
                "упд",
                "поставка",
                "поступление",
                "primary_docs",
                "new_receipt",
            ],
        ),
        cmd(
            (
                "chief_accountant",
                "ledger",
                "aifina.chief_accountant.ledger",
                "open_entry",
            ),
            "cmd_chief_ledger",
            "Учёт и проводки",
            &["ledger.entry.read"],
            &["проводки", "журнал", "ledger"],
        ),
        cmd(
            (
                "chief_accountant",
                "taxes",
                "aifina.chief_accountant.taxes",
                "show_calculation",
            ),
            "cmd_chief_taxes",
            "Налоги и декларации",
            &["tax.register.read"],
            &["налоги", "ндс", "усн", "taxes"],
        ),
        cmd(
            (
                "chief_accountant",
                "edo",
                "aifina.chief_accountant.edo",
                "match_incoming",
            ),
            "cmd_chief_edo",
            "ЭДО",
            &["edo.envelope.read", "doc.primary.read"],
            &["эдо", "обмен", "edo"],
        ),
        cmd(
            (
                "chief_accountant",
                "assets_stock",
                "aifina.chief_accountant.assets_stock",
                "explain_balance",
            ),
            "cmd_chief_assets_stock",
            "ОС и склад",
            &["assets.card.read", "inventory.stock.read"],
            &["склад", "основные средства", "ос", "assets_stock"],
        ),
        cmd(
            (
                "chief_accountant",
                "close",
                "aifina.chief_accountant.close",
                "precheck_close",
            ),
            "cmd_chief_close",
            "Закрытие месяца",
            &["ledger.entry.read"],
            &["закрытие", "close"],
        ),
        cmd(
            (
                "external_auditor",
                "trial_balance",
                "aifina.external_auditor.trial_balance",
                "trial_balance",
            ),
            "cmd_auditor_osv",
            "Оборотно-сальдовая ведомость (аудит)",
            &["report.statutory.read", "ledger.entry.read"],
            &["оборотка", "осв", "оборотно-сальдовая", "trial_balance"],
        ),
        cmd(
            (
                "external_auditor",
                "primary_docs",
                "aifina.external_auditor.primary_docs",
                "inspect",
            ),
            "cmd_auditor_primary_docs",
            "Первичные документы (аудит)",
            &["doc.primary.read"],
            &["первичка", "упд", "поставка", "primary_docs"],
        ),
        cmd(
            (
                "org_admin",
                "roles",
                "aifina.org_admin.roles",
                "review_grant",
            ),
            "cmd_org_admin_roles",
            "Сотрудники и доступ (организация)",
            &["authz.role.read"],
            &["роли", "доступ", "сотрудники", "roles"],
        ),
        cmd(
            (
                "org_admin",
                "plugins",
                "aifina.org_admin.plugins",
                "review_module",
            ),
            "cmd_org_admin_plugins",
            "Модули организации",
            &["plugin.catalog.read"],
            &["модули", "плагины", "plugins"],
        ),
        cmd(
            (
                "instance_admin",
                "roles",
                "aifina.instance_admin.roles",
                "check_scope",
            ),
            "cmd_instance_admin_roles",
            "Роли и область установки",
            &["authz.role.read"],
            &["роли", "доступ", "установка", "roles"],
        ),
        cmd(
            (
                "instance_admin",
                "plugins",
                "aifina.instance_admin.plugins",
                "show_compatibility",
            ),
            "cmd_instance_admin_plugins",
            "Совместимость модулей установки",
            &["plugin.catalog.read"],
            &["модули", "плагины", "plugins"],
        ),
    ]
}

/// Resolve an `aifina.search/v1` request strictly within the server-admitted `TenantCtx`.
pub async fn resolve_search_v1(
    query: &dyn SemanticQuery,
    ctx: &TenantCtx,
    req: &SearchRequestV1,
    host: &SearchHostState,
    permits: impl Fn(&str) -> bool,
) -> Result<SearchResponseV1, ProblemDetails> {
    let cmds = builtin_commands();
    let cfg = PaletteSearchConfig::new(
        SEARCH_SCHEMA_V1,
        TARGETS_VIEW_KEY,
        DOC_ABILITY,
        "aifina",
        &cmds,
    );
    resolve_search_v1_with_config(
        &cfg,
        query,
        ctx,
        req,
        host,
        |role| role == "standalone_owner" || destination(role).is_some(),
        |role| PersonaId::for_navigation(role).map(PersonaId::as_str),
        permits,
    )
    .await
}
