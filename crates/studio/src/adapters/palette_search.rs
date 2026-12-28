//! Versioned (`aifina.search/v1`) renderer-neutral palette search combining
//! authorized primary-document targets with role- and module-gated commands.
use crate::adapters::persona::destination;
use crate::ui_plugin_l1::{ModuleEpochStatus, PlgModuleEpoch};
use aifina_authz::PersonaId;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ports::{QueryRequest, SemanticQuery};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Wire contract identifier agreed in `L76a`.
pub const SEARCH_SCHEMA_V1: &str = "aifina.search/v1";
/// Registered `SemanticQuery` view key for primary-document targets (`L76b`).
pub const TARGETS_VIEW_KEY: &str = "docs.workbench.targets";

const DEFAULT_LIMIT: usize = 3;
const MAX_LIMIT: usize = 50;
const MAX_QUERY_LEN_CHARS: usize = 160;
const DOC_ABILITY: &str = "doc.primary.read";

/// Allowed target kinds for `aifina.search/v1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchItemKind {
    /// Authorized primary-document target.
    Document,
    /// Authorized navigation/action descriptor (never executed implicitly).
    Command,
}

/// Typed `aifina.search/v1` request. Unknown fields (including client-supplied
/// `role`, `orgId`, `permissions`, `abilities`) are rejected with HTTP 422.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchRequestV1 {
    /// Contract version; must equal `"aifina.search/v1"`.
    pub schema_version: String,
    /// Literal substring query (Cyrillic-safe; `%` and `_` are literal).
    #[serde(default)]
    pub query: String,
    /// Requested target kinds (`"document"`, `"command"`). Defaults to both.
    #[serde(default)]
    pub kinds: Option<Vec<String>>,
    /// Window size in `1..=50` (defaults to `3`).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Opaque scope-bound continuation cursor from the previous page.
    #[serde(default)]
    pub cursor: Option<String>,
    /// Optional document lifecycle status filter forwarded to `docs.workbench.targets`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statuses: Option<Vec<String>>,
    /// Optional primary document kind filter forwarded to `docs.workbench.targets`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_kinds: Option<Vec<String>>,
    /// Optional searchable/visible field filter forwarded to `docs.workbench.targets`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
}

/// Scope descriptor echoed in a v1 response (zero hidden counts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchScopeV1 {
    /// Organization owning all returned items.
    pub org_id: String,
    /// Server-verified active role.
    pub role: String,
    /// Monotonic permissions version (`p<policy_epoch>`).
    pub permissions_version: String,
    /// Canonical direction scope enforced by the host.
    pub direction_scope: String,
    /// Snapshot epoch bound to continuation tokens.
    pub snapshot_epoch: u64,
}

/// One authorized search result (`document` or `command`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchItemV1 {
    /// Target kind (`"document"` or `"command"`).
    pub kind: SearchItemKind,
    /// Stable target key (`doc_...` for documents, command id for commands).
    pub key: String,
    /// Authorized display label.
    pub label: String,
    /// Document or command revision/version.
    pub version: i64,
    /// Server-verified role required to open the target.
    pub role: String,
    /// Navigation route key.
    pub route_key: String,
    /// Screen identifier (always present for `command`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_id: Option<String>,
    /// Action identifier (always present for `command`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
}

/// Versioned search response (`aifina.search/v1`). Zero hidden counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchResponseV1 {
    /// Always `"aifina.search/v1"`.
    pub schema_version: String,
    /// `"ok"`, `"empty"`, `"incomplete"`, or `"forbidden"`.
    pub status: String,
    /// Authorized items in deterministic order (`d.id ASC`, then `(screenId, actionId)`).
    pub items: Vec<SearchItemV1>,
    /// Scope-bound continuation cursor, or `None` when exhausted.
    pub next_cursor: Option<String>,
    /// Scope applied to this page.
    pub scope: SearchScopeV1,
}

/// Descriptor for a built-in or module-contributed palette command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandDescriptor {
    /// Stable command identifier.
    pub key: String,
    /// Authorized human-readable label.
    pub label: String,
    /// Command definition version.
    pub version: i64,
    /// Role allowed to see this command.
    pub role: String,
    /// Navigation route key.
    pub route_key: String,
    /// Screen identifier.
    pub screen_id: String,
    /// Action identifier.
    pub action_id: String,
    /// Abilities that must ALL be granted by server-side PDP.
    pub required_abilities: Vec<String>,
    /// Literal lowercase-comparable synonyms (e.g. `"оборотка"`).
    pub synonyms: Vec<String>,
    /// Optional module ID bound to `plg_module_epoch`.
    pub module_id: Option<String>,
    /// Expected active module generation when `module_id` is set.
    pub module_version: Option<i64>,
}

/// Caller-supplied host fence context (live module epochs + context switch epoch).
#[derive(Debug, Clone, Default)]
pub struct SearchHostState {
    /// Live `plg_module_epoch` states keyed by `module_id`.
    pub module_epochs: BTreeMap<String, PlgModuleEpoch>,
    /// Additional commands contributed by installed modules.
    pub module_commands: Vec<CommandDescriptor>,
    /// Monotonic context-switch counter (invalidates cursors even across `A -> B -> A`).
    pub context_epoch: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CursorPhase {
    Document,
    Command,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StudioCursorPayload {
    v: u8,
    org_id: String,
    actor_id: String,
    session_id: String,
    role: String,
    permissions_version: String,
    staff_epoch: u64,
    read_sensitive: bool,
    direction_scope: String,
    context_epoch: u64,
    module_epoch_hash: String,
    query_hash: String,
    kinds: Vec<SearchItemKind>,
    phase: CursorPhase,
    last_kind: SearchItemKind,
    last_key: String,
    doc_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StudioCursorEnvelope {
    payload: StudioCursorPayload,
    digest: String,
}

struct ExpectedStudioCursor<'a> {
    ctx: &'a TenantCtx,
    perm_ver: &'a str,
    dir_scope: &'a str,
    context_epoch: u64,
    module_epoch_hash: &'a str,
    query_hash: &'a str,
    kinds: &'a [SearchItemKind],
}

fn invalid_payload(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail)
        .with_status(422)
        .with_retryable(false)
}

fn cursor_mismatch(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.search.cursor_scope_mismatch", detail)
        .with_status(409)
        .with_retryable(false)
}

fn forbidden(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.permission_denied", detail)
        .with_status(403)
        .with_retryable(false)
}

fn canonical_direction_scope(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed == "*" {
        return "*".to_owned();
    }
    let mut dirs = BTreeSet::new();
    for part in trimmed.split(',') {
        let p = part.trim();
        if !p.is_empty() {
            dirs.insert(p.to_owned());
        }
    }
    dirs.into_iter().collect::<Vec<_>>().join(",")
}

fn module_epoch_digest(
    epochs: &BTreeMap<String, PlgModuleEpoch>,
) -> Result<String, ProblemDetails> {
    let canonical: Vec<_> = epochs
        .values()
        .map(|e| {
            let state = match e.state {
                ModuleEpochStatus::Active => "active",
                ModuleEpochStatus::Parked => "parked",
                ModuleEpochStatus::SecurityRevoked => "revoked",
            };
            json!({"id": e.module_id, "gen": e.generation, "state": state})
        })
        .collect();
    jcs_sha256_hex(&canonical).map_err(crate::domain::invalid)
}

fn encode_cursor(payload: &StudioCursorPayload) -> Result<String, ProblemDetails> {
    let digest = jcs_sha256_hex(payload).map_err(crate::domain::invalid)?;
    let env = StudioCursorEnvelope {
        payload: payload.clone(),
        digest,
    };
    let raw = canonicalize_jcs_string(&env).map_err(crate::domain::invalid)?;
    Ok(URL_SAFE_NO_PAD.encode(raw.as_bytes()))
}

fn decode_cursor(
    token: &str,
    expected: &ExpectedStudioCursor<'_>,
) -> Result<StudioCursorPayload, ProblemDetails> {
    let bytes = URL_SAFE_NO_PAD.decode(token.as_bytes()).map_err(|_| {
        cursor_mismatch("Malformed continuation cursor; restart search or open menu/help")
    })?;
    let env: StudioCursorEnvelope = serde_json::from_slice(&bytes).map_err(|_| {
        cursor_mismatch("Malformed continuation cursor; restart search or open menu/help")
    })?;
    let actual_digest = jcs_sha256_hex(&env.payload).map_err(crate::domain::invalid)?;
    if env.digest != actual_digest {
        return Err(cursor_mismatch(
            "Continuation cursor integrity check failed; restart search or open menu/help",
        ));
    }
    let p = &env.payload;
    if p.v != 1
        || p.org_id != expected.ctx.org_id.as_str()
        || p.actor_id != expected.ctx.actor_id.as_str()
        || p.session_id != expected.ctx.session_id.as_str()
        || p.role != expected.ctx.active_role_id
        || p.permissions_version != expected.perm_ver
        || p.staff_epoch != expected.ctx.staff_epoch
        || p.read_sensitive != expected.ctx.read_sensitive
        || p.direction_scope != expected.dir_scope
        || p.context_epoch != expected.context_epoch
        || p.module_epoch_hash != expected.module_epoch_hash
        || p.query_hash != expected.query_hash
        || p.kinds != expected.kinds
    {
        return Err(cursor_mismatch(
            "Continuation cursor does not match current query, scope, module epoch, or permissions version; restart search",
        ));
    }
    Ok(env.payload)
}

fn parse_kinds(raw: Option<&[String]>) -> Result<Vec<SearchItemKind>, ProblemDetails> {
    let Some(list) = raw else {
        return Ok(vec![SearchItemKind::Document, SearchItemKind::Command]);
    };
    if list.is_empty() {
        return Err(invalid_payload(
            "kinds must not be empty; allowed kinds: document, command",
        ));
    }
    let mut set = BTreeSet::new();
    for k in list {
        match k.as_str() {
            "document" => {
                set.insert(SearchItemKind::Document);
            }
            "command" => {
                set.insert(SearchItemKind::Command);
            }
            other => {
                return Err(invalid_payload(format!(
                    "Unsupported target kind '{other}'; allowed kinds: document, command"
                )));
            }
        }
    }
    Ok(set.into_iter().collect())
}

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

fn command_module_active(c: &CommandDescriptor, epochs: &BTreeMap<String, PlgModuleEpoch>) -> bool {
    let Some(module_id) = c.module_id.as_deref() else {
        return true;
    };
    let Some(epoch) = epochs.get(module_id) else {
        return false;
    };
    if epoch.state != ModuleEpochStatus::Active {
        return false;
    }
    c.module_version
        .is_none_or(|expected| epoch.generation == expected)
}

fn matching_commands(
    ctx: &TenantCtx,
    needle: &str,
    host: &SearchHostState,
    permits: &impl Fn(&str) -> bool,
) -> Vec<SearchItemV1> {
    let Some(persona_id) = PersonaId::for_navigation(&ctx.active_role_id) else {
        return Vec::new();
    };
    let canonical_role = persona_id.as_str();
    let mut out = Vec::new();
    for c in builtin_commands()
        .into_iter()
        .chain(host.module_commands.iter().cloned())
    {
        if c.role != canonical_role {
            continue;
        }
        if c.screen_id.trim().is_empty() || c.action_id.trim().is_empty() {
            continue;
        }
        if !command_module_active(&c, &host.module_epochs) {
            continue;
        }
        if !c.required_abilities.iter().all(|ab| permits(ab)) {
            continue;
        }
        let matches = needle.is_empty()
            || c.label.to_lowercase().contains(needle)
            || c.key.to_lowercase().contains(needle)
            || c.route_key.to_lowercase().contains(needle)
            || c.synonyms.iter().any(|s| s.to_lowercase().contains(needle));
        if !matches {
            continue;
        }
        out.push(SearchItemV1 {
            kind: SearchItemKind::Command,
            key: c.key,
            label: c.label,
            version: c.version,
            role: c.role,
            route_key: c.route_key,
            screen_id: Some(c.screen_id),
            action_id: Some(c.action_id),
        });
    }
    out.sort_by(|a, b| {
        (&a.screen_id, &a.action_id, &a.key).cmp(&(&b.screen_id, &b.action_id, &b.key))
    });
    out
}

/// Resolve an `aifina.search/v1` request strictly within the server-admitted `TenantCtx`.
/// Never accepts role/permissions from the request payload and never executes commands.
pub async fn resolve_search_v1(
    query: &dyn SemanticQuery,
    ctx: &TenantCtx,
    req: &SearchRequestV1,
    host: &SearchHostState,
    permits: impl Fn(&str) -> bool,
) -> Result<SearchResponseV1, ProblemDetails> {
    if req.schema_version != SEARCH_SCHEMA_V1 {
        return Err(invalid_payload(format!(
            "Unsupported search schemaVersion '{}'; expected '{SEARCH_SCHEMA_V1}'",
            req.schema_version
        )));
    }
    if req.query.chars().count() > MAX_QUERY_LEN_CHARS {
        return Err(invalid_payload(
            "Search query exceeds maximum length of 160 characters",
        ));
    }
    let kinds = parse_kinds(req.kinds.as_deref())?;
    let limit = req.limit.unwrap_or(DEFAULT_LIMIT);
    if limit == 0 || limit > MAX_LIMIT {
        return Err(invalid_payload("Search limit must be in 1..=50"));
    }

    let local = ctx.active_role_id == "standalone_owner";
    if !local && destination(&ctx.active_role_id).is_none() {
        return Err(forbidden(
            "Unavailable role for search; open menu or offline help",
        ));
    }

    let want_docs = kinds.contains(&SearchItemKind::Document);
    let want_cmds = kinds.contains(&SearchItemKind::Command);
    let can_read_docs = want_docs && permits(DOC_ABILITY);
    if want_docs && !want_cmds && !can_read_docs {
        return Err(forbidden(
            "Document search requires doc.primary.read; open menu or offline help",
        ));
    }

    let perm_ver = format!("p{}", ctx.policy_epoch);
    let dir_scope = canonical_direction_scope(&ctx.visible_direction_ids);
    let module_hash = module_epoch_digest(&host.module_epochs)?;
    let needle = req.query.trim().to_lowercase();
    let query_hash = jcs_sha256_hex(&needle).map_err(crate::domain::invalid)?;

    let cursor = match req.cursor.as_deref() {
        Some(tok) if !tok.is_empty() => Some(decode_cursor(
            tok,
            &ExpectedStudioCursor {
                ctx,
                perm_ver: &perm_ver,
                dir_scope: &dir_scope,
                context_epoch: host.context_epoch,
                module_epoch_hash: &module_hash,
                query_hash: &query_hash,
                kinds: &kinds,
            },
        )?),
        _ => None,
    };

    let mut items = Vec::new();
    let mut doc_next_cursor: Option<String> = None;
    let mut doc_phase_done = !can_read_docs;
    let mut cmd_after: Option<String> = None;

    if let Some(ref cur) = cursor {
        match cur.phase {
            CursorPhase::Document => {
                doc_phase_done = false;
            }
            CursorPhase::Command => {
                doc_phase_done = true;
                if cur.last_kind == SearchItemKind::Command {
                    cmd_after = Some(cur.last_key.clone());
                }
            }
        }
    }

    if can_read_docs && !doc_phase_done {
        let mut raw_req = serde_json::Map::new();
        raw_req.insert("schemaVersion".into(), json!(SEARCH_SCHEMA_V1));
        raw_req.insert("query".into(), json!(req.query));
        raw_req.insert("kinds".into(), json!(["document"]));
        raw_req.insert("limit".into(), json!(limit));
        if let Some(doc_cur) = cursor.as_ref().and_then(|c| c.doc_cursor.clone()) {
            raw_req.insert("cursor".into(), json!(doc_cur));
        }
        if let Some(statuses) = &req.statuses {
            raw_req.insert("statuses".into(), json!(statuses));
        }
        if let Some(doc_kinds) = &req.doc_kinds {
            raw_req.insert("docKinds".into(), json!(doc_kinds));
        }
        if let Some(fields) = &req.fields {
            raw_req.insert("fields".into(), json!(fields));
        }
        let encoded_req =
            canonicalize_jcs_string(&Value::Object(raw_req)).map_err(crate::domain::invalid)?;
        let mut filter = serde_json::Map::new();
        filter.insert("id".into(), Value::String(encoded_req));
        let page = query
            .execute(
                ctx,
                QueryRequest {
                    view_key: TARGETS_VIEW_KEY.to_owned(),
                    filters: Value::Object(filter),
                    cursor: cursor.as_ref().and_then(|c| c.doc_cursor.clone()),
                    limit: u32::try_from(limit)
                        .map_err(|_| invalid_payload("Search limit must be in 1..=50"))?,
                },
            )
            .await?;
        let doc_items: Vec<SearchItemV1> = match page.data.get("items") {
            Some(v) => serde_json::from_value(v.clone()).map_err(crate::domain::invalid)?,
            None => Vec::new(),
        };
        if doc_items.iter().any(|i| i.kind != SearchItemKind::Document) {
            return Err(crate::domain::invalid(
                "Unexpected non-document item from primary docs",
            ));
        }
        items.extend(doc_items);
        doc_next_cursor = page.next_cursor.or_else(|| {
            page.data
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        doc_phase_done = doc_next_cursor.is_none();
    }

    let mut next_cursor: Option<String> = None;
    if let Some(ref doc_cur) = doc_next_cursor {
        if let Some(last) = items.last() {
            next_cursor = Some(encode_cursor(&StudioCursorPayload {
                v: 1,
                org_id: ctx.org_id.as_str().to_owned(),
                actor_id: ctx.actor_id.as_str().to_owned(),
                session_id: ctx.session_id.as_str().to_owned(),
                role: ctx.active_role_id.clone(),
                permissions_version: perm_ver.clone(),
                staff_epoch: ctx.staff_epoch,
                read_sensitive: ctx.read_sensitive,
                direction_scope: dir_scope.clone(),
                context_epoch: host.context_epoch,
                module_epoch_hash: module_hash.clone(),
                query_hash: query_hash.clone(),
                kinds: kinds.clone(),
                phase: CursorPhase::Document,
                last_kind: SearchItemKind::Document,
                last_key: last.key.clone(),
                doc_cursor: Some(doc_cur.clone()),
            })?);
        }
    } else if want_cmds && doc_phase_done {
        let all_cmds = matching_commands(ctx, &needle, host, &permits);
        let filtered: Vec<_> = match cmd_after {
            Some(ref last_key) => {
                let start = all_cmds
                    .iter()
                    .position(|c| &c.key == last_key)
                    .ok_or_else(|| cursor_mismatch("Command cursor target no longer accessible"))?;
                all_cmds.into_iter().skip(start + 1).collect()
            }
            None => all_cmds,
        };
        if items.len() < limit {
            let remaining = limit - items.len();
            let has_more_cmds = filtered.len() > remaining;
            items.extend(filtered.into_iter().take(remaining));
            if has_more_cmds && let Some(last) = items.last() {
                next_cursor = Some(encode_cursor(&StudioCursorPayload {
                    v: 1,
                    org_id: ctx.org_id.as_str().to_owned(),
                    actor_id: ctx.actor_id.as_str().to_owned(),
                    session_id: ctx.session_id.as_str().to_owned(),
                    role: ctx.active_role_id.clone(),
                    permissions_version: perm_ver.clone(),
                    staff_epoch: ctx.staff_epoch,
                    read_sensitive: ctx.read_sensitive,
                    direction_scope: dir_scope.clone(),
                    context_epoch: host.context_epoch,
                    module_epoch_hash: module_hash,
                    query_hash,
                    kinds,
                    phase: CursorPhase::Command,
                    last_kind: SearchItemKind::Command,
                    last_key: last.key.clone(),
                    doc_cursor: None,
                })?);
            }
        } else if !filtered.is_empty()
            && let Some(last) = items.last()
        {
            next_cursor = Some(encode_cursor(&StudioCursorPayload {
                v: 1,
                org_id: ctx.org_id.as_str().to_owned(),
                actor_id: ctx.actor_id.as_str().to_owned(),
                session_id: ctx.session_id.as_str().to_owned(),
                role: ctx.active_role_id.clone(),
                permissions_version: perm_ver.clone(),
                staff_epoch: ctx.staff_epoch,
                read_sensitive: ctx.read_sensitive,
                direction_scope: dir_scope.clone(),
                context_epoch: host.context_epoch,
                module_epoch_hash: module_hash,
                query_hash,
                kinds,
                phase: CursorPhase::Command,
                last_kind: SearchItemKind::Document,
                last_key: last.key.clone(),
                doc_cursor: None,
            })?);
        }
    }

    let status = if items.is_empty() { "empty" } else { "ok" };
    Ok(SearchResponseV1 {
        schema_version: SEARCH_SCHEMA_V1.to_owned(),
        status: status.to_owned(),
        items,
        next_cursor,
        scope: SearchScopeV1 {
            org_id: ctx.org_id.as_str().to_owned(),
            role: ctx.active_role_id.clone(),
            permissions_version: perm_ver,
            direction_scope: dir_scope,
            snapshot_epoch: host.context_epoch,
        },
    })
}

/// Ticket fencing one in-flight search request against context switches and newer typing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchTicket {
    /// Context epoch active when the request started (bumped on `A -> B -> A`, role change, revocation).
    pub context_epoch: u64,
    /// Monotonic request sequence active when the request started.
    pub request_seq: u64,
}

/// Host-side search state surviving widget redraws and rejecting late/revoked responses (`Z243`).
#[derive(Debug, Default)]
pub struct PaletteSearchSession {
    context_epoch: u64,
    request_seq: u64,
    active_org_id: String,
    active_role: String,
    active_policy_epoch: u64,
    active_query: String,
    selected_key: Option<String>,
    focus_target: Option<String>,
}

impl PaletteSearchSession {
    /// Initialize or switch active context; always increments `context_epoch` and wipes prior query/selection.
    pub fn switch_context(
        &mut self,
        org_id: impl Into<String>,
        role: impl Into<String>,
        policy_epoch: u64,
    ) {
        self.context_epoch = self.context_epoch.saturating_add(1);
        self.request_seq = self.request_seq.saturating_add(1);
        self.active_org_id = org_id.into();
        self.active_role = role.into();
        self.active_policy_epoch = policy_epoch;
        self.active_query.clear();
        self.selected_key = None;
        self.focus_target = None;
    }

    /// Clear all text, selection, and focus on revocation (`p7 -> p8`).
    pub fn clear_on_revocation(&mut self, new_policy_epoch: u64) {
        self.context_epoch = self.context_epoch.saturating_add(1);
        self.request_seq = self.request_seq.saturating_add(1);
        self.active_policy_epoch = new_policy_epoch;
        self.active_query.clear();
        self.selected_key = None;
        self.focus_target = None;
    }

    /// Record a new query and return its fencing ticket.
    pub fn begin_query(&mut self, query: impl Into<String>) -> SearchTicket {
        self.request_seq = self.request_seq.saturating_add(1);
        self.active_query = query.into();
        SearchTicket {
            context_epoch: self.context_epoch,
            request_seq: self.request_seq,
        }
    }

    /// Accept a response only when ticket, org, role, and policy epoch all match live state.
    pub fn accept_response(&self, ticket: SearchTicket, resp: &SearchResponseV1) -> bool {
        ticket.context_epoch == self.context_epoch
            && ticket.request_seq == self.request_seq
            && resp.scope.org_id == self.active_org_id
            && resp.scope.role == self.active_role
            && resp.scope.permissions_version == format!("p{}", self.active_policy_epoch)
    }

    /// Record selected item and return focus target for post-check restoration.
    pub fn set_selection_and_focus(&mut self, key: impl Into<String>, focus: impl Into<String>) {
        self.selected_key = Some(key.into());
        self.focus_target = Some(focus.into());
    }

    /// Current context epoch (to pass into `SearchHostState::context_epoch`).
    #[must_use]
    pub const fn context_epoch(&self) -> u64 {
        self.context_epoch
    }

    /// Current query text (empty after switch/revocation).
    #[must_use]
    pub fn active_query(&self) -> &str {
        &self.active_query
    }

    /// Current selected key (none after switch/revocation).
    #[must_use]
    pub fn selected_key(&self) -> Option<&str> {
        self.selected_key.as_deref()
    }

    /// Current focus target (none after switch/revocation).
    #[must_use]
    pub fn focus_target(&self) -> Option<&str> {
        self.focus_target.as_deref()
    }
}
